//! The declaration check of an expression, steps 1 to 7.
//! See `design/rules#declaration-check` and `reference/cel#supported-features`.
//!
//! The checker walks the parsed tree once. It gives each node a type where
//! the words tell it, adds up the static cost, and lists the relation calls
//! for the snapshot loader.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use bembel_core::field::{FieldDef, FieldType, Mode};
use bembel_core::id::{FieldPath, WordName, WordRef};
use bembel_core::limits;
use bembel_core::units;
use bembel_core::word::{Declaration, Word};
use cel::common::ast::{
    CallExpr, ComprehensionExpr, EntryExpr, Expr, IdedExpr, LiteralValue, SelectExpr, SourceInfo,
    operators,
};

use crate::builtin::{Builtin, VALUE_LIST};
use crate::env::{CelError, CheckEnv, Checked, RelationCall, RuleLimits, Usage, WordLookup};
use crate::function::FunctionDef;
use crate::program::{FieldInfo, MEMBERS, Program, Shape};
use crate::snapshot::{FindValue, Relation};

/// The most nodes of the parsed tree, after macro expansion.
pub(crate) const MAX_NODES: usize = 1000;
/// The parsed tree is at most this deep, after macro expansion. The
/// evaluation recurses once for each level, on the stack of its thread.
pub(crate) const MAX_DEPTH: u32 = 32;
/// Comprehensions nest at most this deep.
pub(crate) const MAX_NESTING: u32 = 2;
/// Relation calls nest at most this deep.
pub(crate) const MAX_RELATION_DEPTH: u8 = 2;
/// `observed`, `drift` and `passes` read one more level.
const MAX_VALUE_DEPTH: u8 = MAX_RELATION_DEPTH + 1;
/// `ancestors` follows at most this many parents.
pub(crate) const MAX_TREE_HOPS: u32 = limits::TREE_DEPTH as u32;
/// A rule with more hops impacts all records of its `on` kind.
const IMPACT_HOPS: u32 = 3;

/// Namespaces of CEL extension libraries.
const EXTENSIONS: &[&str] = &[
    "math", "strings", "sets", "lists", "base64", "cel", "encoders", "ext", "regex", "proto",
];

/// The variables of each usage. `params` only in filters and columns.
const VARIABLES: &[&str] = &["self", "now", "ctx"];

/// The type of a node, where the words tell it.
#[derive(Debug, Clone, PartialEq)]
enum Ty {
    Dyn,
    Null,
    Bool,
    Int,
    UInt,
    Double,
    String,
    Bytes,
    Timestamp,
    Duration,
    /// A string of the list.
    Enum(WordRef),
    List(Box<Ty>),
    /// A map with string keys.
    Map(Box<Ty>),
    /// A record. `None`: the kind is not known.
    Record(Option<WordRef>),
    /// The fields of one word in a record: `self.<alias>`.
    Fields(WordName),
    Quantity,
    Ctx,
    Params,
}

impl Ty {
    fn of_field(def: &FieldDef) -> Ty {
        let list = || def.list.clone().map_or(Ty::String, Ty::Enum);
        match def.ty {
            FieldType::String
            | FieldType::Text
            | FieldType::Url
            | FieldType::SecretRef
            | FieldType::Date
            | FieldType::Ref
            | FieldType::Ip
            | FieldType::Cidr
            | FieldType::Mac => Ty::String,
            FieldType::Enum => list(),
            FieldType::Set => Ty::List(Box::new(list())),
            FieldType::Integer => Ty::Int,
            FieldType::Decimal => Ty::Double,
            FieldType::Boolean => Ty::Bool,
            FieldType::Timestamp => Ty::Timestamp,
            FieldType::Duration => Ty::Duration,
            FieldType::Quantity => Ty::Quantity,
            FieldType::Json => Ty::Map(Box::new(Ty::Dyn)),
            FieldType::Window => Ty::Map(Box::new(Ty::String)),
            FieldType::Units => Ty::Dyn,
        }
    }

    fn name(&self) -> String {
        match self {
            Ty::Dyn => "dyn".into(),
            Ty::Null => "null".into(),
            Ty::Bool => "bool".into(),
            Ty::Int => "int".into(),
            Ty::UInt => "uint".into(),
            Ty::Double => "double".into(),
            Ty::String | Ty::Enum(_) => "string".into(),
            Ty::Bytes => "bytes".into(),
            Ty::Timestamp => "timestamp".into(),
            Ty::Duration => "duration".into(),
            Ty::List(item) => format!("list({})", item.name()),
            Ty::Map(_) | Ty::Ctx | Ty::Params | Ty::Fields(_) => "map".into(),
            Ty::Quantity => "quantity".into(),
            Ty::Record(Some(kind)) => format!("record of {kind}"),
            Ty::Record(None) => "record".into(),
        }
    }

    fn is_numeric(&self) -> bool {
        matches!(self, Ty::Int | Ty::UInt | Ty::Double)
    }

    fn is_open(&self) -> bool {
        matches!(self, Ty::Dyn | Ty::Null)
    }

    fn is_string(&self) -> bool {
        matches!(self, Ty::String | Ty::Enum(_))
    }

    fn is_map_like(&self) -> bool {
        matches!(
            self,
            Ty::Map(_) | Ty::Quantity | Ty::Fields(_) | Ty::Ctx | Ty::Params | Ty::Record(_)
        )
    }

    /// True when the two types can be equal at run time.
    fn compatible(&self, other: &Ty) -> bool {
        if self.is_open() || other.is_open() {
            return true;
        }
        if self.is_numeric() && other.is_numeric() {
            return true;
        }
        if self.is_string() && other.is_string() {
            return true;
        }
        if self.is_map_like() && other.is_map_like() {
            return true;
        }
        match (self, other) {
            (Ty::List(a), Ty::List(b)) => a.compatible(b),
            (a, b) => std::mem::discriminant(a) == std::mem::discriminant(b),
        }
    }

    /// The type of a node that is one of two.
    fn join(&self, other: &Ty) -> Ty {
        match (self, other) {
            (a, b) if a == b => a.clone(),
            (Ty::Dyn | Ty::Null, b) => b.clone(),
            (a, Ty::Dyn | Ty::Null) => a.clone(),
            (a, b) if a.is_string() && b.is_string() => Ty::String,
            (Ty::Record(_), Ty::Record(_)) => Ty::Record(None),
            (Ty::List(a), Ty::List(b)) => Ty::List(Box::new(a.join(b))),
            _ => Ty::Dyn,
        }
    }

    /// The type of the items of a list, or of the keys of a map.
    fn items(&self) -> Option<Ty> {
        match self {
            Ty::List(item) => Some((**item).clone()),
            Ty::Map(_) => Some(Ty::String),
            Ty::Dyn => Some(Ty::Dyn),
            _ => None,
        }
    }
}

/// A literal value of a node.
#[derive(Debug, Clone, PartialEq)]
enum Lit {
    Str(String),
    Other,
}

/// What the checker knows of a node.
#[derive(Debug, Clone)]
struct Info {
    ty: Ty,
    cost: u64,
    /// The maximum size of a list or a map.
    size: u64,
    /// For a record of the snapshot, or a list of them: the relation depth.
    /// `self` has 0.
    depth: Option<u8>,
    /// For a record: the hops from `self`.
    hops: u32,
    lit: Option<Lit>,
    /// True for `self` and for `self.<alias>`.
    of_self: bool,
    /// For `self.<alias>.<field>`: the field.
    self_field: Option<FieldPath>,
    /// For `params.<name>`: the name.
    param: Option<String>,
}

impl Info {
    fn of(ty: Ty) -> Self {
        Self {
            ty,
            cost: 1,
            size: 1,
            depth: None,
            hops: 0,
            lit: None,
            of_self: false,
            self_field: None,
            param: None,
        }
    }

    fn list(ty: Ty, size: u64) -> Self {
        Self {
            size,
            ..Self::of(Ty::List(Box::new(ty)))
        }
    }

    fn cost(mut self, cost: u64) -> Self {
        self.cost = cost;
        self
    }

    /// A value whose size the check does not know: a list, a map or an
    /// open value has the size of a value list.
    fn open(ty: Ty) -> Self {
        let size = if matches!(ty, Ty::List(_) | Ty::Map(_) | Ty::Dyn) {
            VALUE_LIST
        } else {
            1
        };
        Self {
            size,
            ..Self::of(ty)
        }
    }
}

/// The record argument of a function.
struct RecordArg {
    kind: Option<WordRef>,
    depth: u8,
    hops: u32,
}

/// Runs steps 1 to 7 and compiles the program.
pub(crate) fn check(
    cel_env: &cel::Env,
    pack: &[FunctionDef],
    limits: &RuleLimits,
    source: &str,
    env: &CheckEnv<'_>,
) -> Result<Checked, CelError> {
    if source.len() > limits::CEL_BYTES {
        return Err(CelError {
            position: Some((1, 1)),
            reason: format!("the expression has more than {} bytes", limits::CEL_BYTES),
        });
    }
    let (expr, info) = parse(cel_env, source)?.map_err(|errors| {
        let first = errors.errors.first();
        // The error of the recursion limit has no position in the source.
        if first.is_some_and(|e| e.msg.contains("Recursion limit")) {
            return CelError {
                position: Some((1, 1)),
                reason: "the expression does not parse: it nests too deep".into(),
            };
        }
        CelError {
            position: first.map(|e| (to_u32(e.pos.0), to_u32(e.pos.1))),
            reason: first.map_or_else(
                || "the expression does not parse".into(),
                |e| format!("the expression does not parse: {}", e.msg),
            ),
        }
    })?;
    let mut walker = Walker::new(env, pack, source, &info);
    for (alias, word) in env.uses {
        if env.words.word(word).is_none() {
            return Err(CelError {
                position: None,
                reason: format!("uses: the word {word} is unknown"),
            });
        }
        walker.aliases.insert(alias.clone(), word.name.clone());
    }
    let root = walker.walk(&expr, expr.id)?;
    if env.usage.is_boolean() && !matches!(root.ty, Ty::Bool | Ty::Dyn) {
        return Err(walker.error(
            expr.id,
            format!("the expression must give a bool, not {}", root.ty.name()),
        ));
    }
    if root.cost > limits.max_static_cost {
        return Err(walker.error(
            expr.id,
            format!(
                "the static cost {} is above the limit {}",
                root.cost, limits.max_static_cost
            ),
        ));
    }
    let mut expr = expr;
    crate::eval::meter(&mut expr);
    let program = Program {
        expr,
        on: env.on.name.clone(),
        shapes: walker.shapes,
        aliases: walker.aliases,
        fields: walker.field_infos,
        agent: env.agent,
    };
    Ok(Checked {
        source: source.to_owned(),
        usage: env.usage,
        static_cost: root.cost,
        relations: walker.relations,
        reads: walker.reads,
        impacts_all: walker.impacts_all,
        fields: walker.fields.into_iter().collect(),
        program: Arc::new(program),
    })
}

/// The parser of the `cel` crate recurses several frames deep for each level
/// of the source, and its recursion limit counts only some of them. One
/// level takes more than 100 KiB of stack in a build without optimisation.
/// Thus the parse runs on its own thread with this stack. The memory of the
/// stack is reserved, not used, until the parse goes deep.
const PARSE_STACK: usize = 256 * 1024 * 1024;

type Parsed = Result<(IdedExpr, SourceInfo), cel::ParseErrors>;

/// Parses the source on a thread with [`PARSE_STACK`].
fn parse(cel_env: &cel::Env, source: &str) -> Result<Parsed, CelError> {
    let failed = |what: &str| CelError {
        position: Some((1, 1)),
        reason: format!("the expression does not parse: {what}"),
    };
    std::thread::scope(|scope| {
        let parser = std::thread::Builder::new()
            .name("cel-parse".into())
            .stack_size(PARSE_STACK)
            .spawn_scoped(scope, || {
                cel_env
                    .parser()
                    .enable_ident_escape_syntax(true)
                    .parse_with_source_info(source)
            })
            .map_err(|_| failed("no thread for the parser"))?;
        parser.join().map_err(|_| failed("the parser failed"))
    })
}

fn to_u32(n: isize) -> u32 {
    u32::try_from(n.max(1)).unwrap_or(u32::MAX)
}

/// Line and column, from 1, of a character offset.
fn line_column(source: &str, offset: usize) -> (u32, u32) {
    let (mut line, mut column) = (1u32, 1u32);
    for (index, c) in source.chars().enumerate() {
        if index >= offset {
            break;
        }
        if c == '\n' {
            line += 1;
            column = 1;
        } else {
            column += 1;
        }
    }
    (line, column)
}

struct Walker<'a, 'e> {
    env: &'a CheckEnv<'e>,
    words: &'e dyn WordLookup,
    pack: &'a [FunctionDef],
    source: &'a str,
    info: &'a SourceInfo,
    /// Comprehension variables, innermost last.
    scopes: Vec<(String, Info)>,
    nesting: u32,
    nodes: usize,
    /// The level of the node under check.
    depth: u32,
    relations: Vec<RelationCall>,
    reads: Vec<WordRef>,
    fields: BTreeSet<FieldPath>,
    shapes: HashMap<WordName, Shape>,
    aliases: BTreeMap<String, WordName>,
    field_infos: HashMap<FieldPath, FieldInfo>,
    impacts_all: bool,
}

type Checking<T> = Result<T, CelError>;

impl<'a, 'e> Walker<'a, 'e> {
    fn new(
        env: &'a CheckEnv<'e>,
        pack: &'a [FunctionDef],
        source: &'a str,
        info: &'a SourceInfo,
    ) -> Self {
        Self {
            env,
            words: env.words,
            pack,
            source,
            info,
            scopes: Vec::new(),
            nesting: 0,
            nodes: 0,
            depth: 0,
            relations: Vec::new(),
            reads: Vec::new(),
            fields: BTreeSet::new(),
            shapes: HashMap::new(),
            aliases: BTreeMap::new(),
            field_infos: HashMap::new(),
            impacts_all: false,
        }
    }

    fn error(&self, id: u64, reason: impl Into<String>) -> CelError {
        let position = self
            .info
            .offset_for(id)
            .map(|(start, _)| line_column(self.source, start as usize));
        CelError {
            position: position.or(Some((1, 1))),
            reason: reason.into(),
        }
    }

    fn walk(&mut self, expr: &IdedExpr, at: u64) -> Checking<Info> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            let at = if self.info.offset_for(expr.id).is_some() {
                expr.id
            } else {
                at
            };
            return Err(self.error(
                at,
                format!("the expression nests more than {MAX_DEPTH} levels deep"),
            ));
        }
        let info = self.walk_node(expr, at);
        self.depth -= 1;
        info
    }

    fn walk_node(&mut self, expr: &IdedExpr, at: u64) -> Checking<Info> {
        self.nodes += 1;
        let at = if self.info.offset_for(expr.id).is_some() {
            expr.id
        } else {
            at
        };
        if self.nodes > MAX_NODES {
            return Err(self.error(
                at,
                format!("the expression has more than {MAX_NODES} nodes"),
            ));
        }
        match &expr.expr {
            Expr::Unspecified => Err(self.error(at, "the expression is not complete")),
            Expr::Literal(literal) => Ok(literal_info(literal)),
            Expr::Ident(name) => self.ident(name, at),
            Expr::Select(select) => self.select(select, at),
            Expr::Call(call) => self.call(call, at),
            Expr::List(list) => {
                if !list.optional_indices.is_empty() {
                    return Err(self.error(at, "optional values are not supported"));
                }
                let mut ty = Ty::Null;
                let (mut cost, mut depth) = (1u64, None);
                // The evaluation meters each item in one more call.
                self.depth += 1;
                for element in &list.elements {
                    let item = self.walk(element, at)?;
                    ty = ty.join(&item.ty);
                    cost = cost.saturating_add(item.cost);
                    depth = max_depth(depth, item.depth);
                }
                self.depth -= 1;
                let ty = if ty == Ty::Null && list.elements.is_empty() {
                    Ty::Dyn
                } else {
                    ty
                };
                Ok(Info {
                    depth,
                    ..Info::list(ty, list.elements.len() as u64).cost(cost)
                })
            }
            Expr::Map(map) => {
                let (mut ty, mut cost) = (Ty::Null, 1u64);
                for entry in &map.entries {
                    let EntryExpr::MapEntry(entry_expr) = &entry.expr else {
                        return Err(self.error(at, "message fields are not supported"));
                    };
                    if entry_expr.optional {
                        return Err(self.error(at, "optional values are not supported"));
                    }
                    let key = self.walk(&entry_expr.key, at)?;
                    if !matches!(
                        key.ty,
                        Ty::String | Ty::Enum(_) | Ty::Int | Ty::UInt | Ty::Bool | Ty::Dyn
                    ) {
                        return Err(
                            self.error(at, format!("a map key cannot be a {}", key.ty.name()))
                        );
                    }
                    self.depth += 1;
                    let value = self.walk(&entry_expr.value, at)?;
                    self.depth -= 1;
                    ty = ty.join(&value.ty);
                    cost = cost.saturating_add(key.cost).saturating_add(value.cost);
                }
                Ok(Info {
                    size: map.entries.len() as u64,
                    ..Info::of(Ty::Map(Box::new(ty))).cost(cost)
                })
            }
            Expr::Struct(message) => Err(self.error(
                at,
                format!("message types are not supported: {}", message.type_name),
            )),
            Expr::Comprehension(comprehension) => self.comprehension(comprehension, at),
        }
    }

    fn ident(&mut self, name: &str, at: u64) -> Checking<Info> {
        if let Some((_, bound)) = self.scopes.iter().rev().find(|(n, _)| n == name) {
            return Ok(Info {
                lit: None,
                self_field: None,
                param: None,
                ..bound.clone()
            }
            .cost(1));
        }
        match name {
            "self" => {
                let on = self.env.on.clone();
                self.shape(&on, at)?;
                Ok(Info {
                    depth: Some(0),
                    of_self: true,
                    ..Info::of(Ty::Record(Some(on)))
                })
            }
            "now" => Ok(Info::of(Ty::Timestamp)),
            "ctx" => Ok(Info::of(Ty::Ctx)),
            "params" if self.env.usage.has_params() => Ok(Info::of(Ty::Params)),
            "params" => Err(self.error(at, "params is only in the filters of screens and queries")),
            "optional" => Err(self.error(at, "optional values are not supported")),
            ns if EXTENSIONS.contains(&ns) => Err(self.error(
                at,
                format!("the CEL extension library {ns} is not supported"),
            )),
            _ => Err(self.error(
                at,
                format!(
                    "unknown identifier {name}; the variables are {}{}",
                    VARIABLES.join(", "),
                    if self.env.usage.has_params() {
                        ", params"
                    } else {
                        ""
                    }
                ),
            )),
        }
    }

    /// Computes the shape of the records of a kind or an aspect.
    fn shape(&mut self, kind: &WordRef, at: u64) -> Checking<()> {
        if self.shapes.contains_key(&kind.name) {
            return Ok(());
        }
        let words = self.words;
        let word = words
            .word(kind)
            .ok_or_else(|| self.error(at, format!("the word {kind} is unknown")))?;
        let mut members: Vec<&Word> = vec![word];
        match &word.declaration {
            Declaration::Kind(_) => members.extend(words.aspects_of(kind)),
            Declaration::Aspect(aspect) => {
                for applies in &aspect.applies_to {
                    if let Some(kind_word) = words.word(applies) {
                        members.push(kind_word);
                        members.extend(words.aspects_of(applies));
                    }
                }
            }
            _ => {
                return Err(self.error(at, format!("{kind} is not a kind or an aspect")));
            }
        }
        let mut shape = Shape::default();
        for member in &members {
            let alias = member.name.alias();
            if MEMBERS.contains(&alias) {
                continue;
            }
            match shape.aliases.get(alias) {
                Some(Some(other)) if *other != member.name => {
                    shape.aliases.insert(alias.to_owned(), None);
                }
                Some(_) => {}
                None => {
                    shape
                        .aliases
                        .insert(alias.to_owned(), Some(member.name.clone()));
                }
            }
            for (name, def) in member.declaration.fields().into_iter().flatten() {
                if let Ok(path) = FieldPath::new(member.name.clone(), name) {
                    self.field_infos.insert(path, FieldInfo::of(def));
                }
            }
        }
        for (alias, word) in self.env.uses {
            if members.iter().any(|m| m.name == word.name) {
                shape.aliases.insert(alias.clone(), Some(word.name.clone()));
            }
        }
        self.shapes.insert(kind.name.clone(), shape);
        Ok(())
    }

    /// The word of an alias of a record. For a record whose kind the check
    /// does not know: an alias of `uses`, else a kind or an aspect of the
    /// team of `on` with that name. `None`: no word has the alias. An agent
    /// cannot read such an alias, because the check cannot see if its
    /// fields are sensitive.
    fn alias_word(
        &mut self,
        kind: Option<&WordRef>,
        alias: &str,
        at: u64,
    ) -> Checking<Option<WordName>> {
        if let Some(kind) = kind {
            self.shape(kind, at)?;
            return match self.shapes[&kind.name].word(alias) {
                Some(Ok(word)) => Ok(Some(word.clone())),
                Some(Err(())) => Err(self.error(
                    at,
                    format!("the alias {alias} names two words; give one a name in uses"),
                )),
                None => Err(self.error(at, format!("the records of {kind} have no alias {alias}"))),
            };
        }
        if let Some(word) = self.aliases.get(alias) {
            return Ok(Some(word.clone()));
        }
        let team = &self.env.on.name.team;
        if let Ok(name) = WordName::new(team, alias) {
            let declaration = self
                .words
                .word(&WordRef::local(name.clone()))
                .map(|w| &w.declaration);
            if matches!(
                declaration,
                Some(Declaration::Kind(_) | Declaration::Aspect(_))
            ) {
                return Ok(Some(name));
            }
        }
        if self.env.agent {
            return Err(self.error(
                at,
                format!(
                    "the kind of the record is not known and the team {team} has no word {alias}; \
                     an agent cannot read the alias {alias}"
                ),
            ));
        }
        Ok(None)
    }

    /// The word of an alias in a string argument such as `'alias.field'`:
    /// an alias of the record, of `uses`, or a word of the team of `on`.
    fn free_alias(&mut self, kind: Option<&WordRef>, alias: &str, at: u64) -> Checking<WordName> {
        if let Some(kind) = kind {
            self.shape(kind, at)?;
            match self.shapes[&kind.name].word(alias) {
                Some(Ok(word)) => return Ok(word.clone()),
                Some(Err(())) => {
                    return Err(self.error(
                        at,
                        format!("the alias {alias} names two words; give one a name in uses"),
                    ));
                }
                None => {}
            }
        }
        if let Some(word) = self.aliases.get(alias) {
            return Ok(word.clone());
        }
        let team = &self.env.on.name.team;
        if let Ok(name) = WordName::new(team, alias)
            && self.words.word(&WordRef::local(name.clone())).is_some()
        {
            self.aliases.insert(alias.to_owned(), name.clone());
            return Ok(name);
        }
        Err(self.error(
            at,
            format!("the alias {alias} is unknown; name its word in uses"),
        ))
    }

    /// Records the use of a field and runs step 7.
    fn use_field(&mut self, path: &FieldPath, def: &FieldDef, at: u64) -> Checking<()> {
        if self.env.agent && def.is_redacted_for_agents() {
            return Err(self.error(at, format!("{path} is sensitive; an agent cannot name it")));
        }
        self.fields.insert(path.clone());
        self.field_infos
            .entry(path.clone())
            .or_insert_with(|| FieldInfo::of(def));
        Ok(())
    }

    fn field_def(&self, path: &FieldPath, at: u64) -> Checking<FieldDef> {
        self.words
            .field(path)
            .cloned()
            .ok_or_else(|| self.error(at, format!("{} has no field {}", path.word, path.field)))
    }

    fn select(&mut self, select: &SelectExpr, at: u64) -> Checking<Info> {
        let operand = self.walk(&select.operand, at)?;
        let mut info = self.member(&operand, &select.field, at)?;
        info.cost = operand.cost.saturating_add(1);
        if select.test {
            return Ok(Info::of(Ty::Bool).cost(info.cost));
        }
        Ok(info)
    }

    /// The member `name` of a value.
    fn member(&mut self, operand: &Info, name: &str, at: u64) -> Checking<Info> {
        match &operand.ty {
            Ty::Record(kind) => match name {
                "id" | "kind" | "space" | "state" => Ok(Info::of(Ty::String)),
                "sketch" => Ok(Info::of(Ty::Bool)),
                "estimates" => Ok(Info::list(Ty::String, VALUE_LIST)),
                alias => {
                    let word = self.alias_word(kind.as_ref(), alias, at)?;
                    Ok(match word {
                        Some(word) => Info {
                            of_self: operand.of_self,
                            ..Info::of(Ty::Fields(word))
                        },
                        None => Info::of(Ty::Dyn),
                    })
                }
            },
            Ty::Fields(word) => {
                let path = FieldPath::new(word.clone(), name)
                    .map_err(|_| self.error(at, format!("{word} has no field {name}")))?;
                let def = self.field_def(&path, at)?;
                self.use_field(&path, &def, at)?;
                let ty = Ty::of_field(&def);
                let size = if matches!(ty, Ty::List(_) | Ty::Map(_)) {
                    VALUE_LIST
                } else {
                    1
                };
                Ok(Info {
                    size,
                    self_field: operand.of_self.then_some(path),
                    ..Info::of(ty)
                })
            }
            Ty::Ctx => match name {
                "space" | "branch" | "change_set" => Ok(Info::of(Ty::String)),
                _ => Err(self.error(at, format!("ctx has no member {name}"))),
            },
            Ty::Params => {
                let def = self
                    .env
                    .params
                    .get(name)
                    .ok_or_else(|| self.error(at, format!("params has no member {name}")))?;
                Ok(Info {
                    param: Some(name.to_owned()),
                    ..Info::open(Ty::of_field(def))
                })
            }
            Ty::Quantity => match name {
                "value" => Ok(Info::of(Ty::Double)),
                "unit" => Ok(Info::of(Ty::String)),
                _ => Err(self.error(at, format!("a quantity has no member {name}"))),
            },
            Ty::Map(value) => Ok(Info::open((**value).clone())),
            Ty::Dyn => Ok(Info::open(Ty::Dyn)),
            other => Err(self.error(at, format!("a {} has no member {name}", other.name()))),
        }
    }

    fn comprehension(&mut self, c: &ComprehensionExpr, at: u64) -> Checking<Info> {
        if c.iter_var2.is_some() {
            return Err(self.error(at, "comprehensions with two variables are not supported"));
        }
        let range = self.walk(&c.iter_range, at)?;
        let item_ty = range
            .ty
            .items()
            .ok_or_else(|| self.error(at, format!("a {} is not a list", range.ty.name())))?;
        let item = Info {
            depth: range.depth,
            hops: range.hops,
            size: VALUE_LIST,
            ..Info::of(item_ty)
        };
        let count = range.size.max(1);
        self.nesting += 1;
        if self.nesting > MAX_NESTING {
            return Err(self.error(
                at,
                format!("comprehensions nest at most {MAX_NESTING} deep"),
            ));
        }
        let init = self.walk(&c.accu_init, at)?;
        self.scopes.push((c.iter_var.clone(), item));
        self.scopes.push((c.accu_var.clone(), init.clone()));
        let condition = self.walk(&c.loop_cond, at)?;
        let step = self.walk(&c.loop_step, at)?;
        let accu = match (&init.ty, &step.ty) {
            (Ty::List(_), Ty::List(_)) => Info {
                size: count,
                ..step.clone()
            },
            _ => init.clone(),
        };
        self.scopes.pop();
        self.scopes.push((c.accu_var.clone(), accu.cost(1)));
        let result = self.walk(&c.result, at)?;
        self.scopes.pop();
        self.scopes.pop();
        self.nesting -= 1;
        let body = condition.cost.saturating_add(step.cost);
        let cost = range
            .cost
            .saturating_add(init.cost)
            .saturating_add(count.saturating_mul(body))
            .saturating_add(result.cost)
            .saturating_add(1);
        Ok(Info {
            size: count,
            lit: None,
            of_self: false,
            self_field: None,
            param: None,
            ..result
        }
        .cost(cost))
    }

    fn call(&mut self, call: &CallExpr, at: u64) -> Checking<Info> {
        let name = call.func_name.as_str();
        let args = &call.args;
        if let Some(target) = &call.target {
            return self.member_call(name, target, args, at);
        }
        match name {
            operators::LOGICAL_AND | operators::LOGICAL_OR => {
                let infos = self.walk_args(name, args, 2, at)?;
                for info in &infos {
                    self.expect_bool(info, name, at)?;
                }
                Ok(Info::of(Ty::Bool).cost(sum_cost(&infos)))
            }
            operators::LOGICAL_NOT => {
                let infos = self.walk_args("!", args, 1, at)?;
                self.expect_bool(&infos[0], "!", at)?;
                Ok(Info::of(Ty::Bool).cost(sum_cost(&infos)))
            }
            operators::NOT_STRICTLY_FALSE => {
                let infos = self.walk_args(name, args, 1, at)?;
                Ok(Info::of(Ty::Bool).cost(sum_cost(&infos)))
            }
            operators::EQUALS | operators::NOT_EQUALS => self.equality(args, at),
            operators::LESS
            | operators::LESS_EQUALS
            | operators::GREATER
            | operators::GREATER_EQUALS => self.ordering(args, at),
            operators::ADD
            | operators::SUBSTRACT
            | operators::MULTIPLY
            | operators::DIVIDE
            | operators::MODULO => self.arithmetic(name, args, at),
            operators::NEGATE => {
                let infos = self.walk_args("-", args, 1, at)?;
                let ty = infos[0].ty.clone();
                if !(ty.is_numeric() || matches!(ty, Ty::Duration | Ty::Dyn)) {
                    return Err(self.error(at, format!("cannot negate a {}", ty.name())));
                }
                Ok(Info::of(ty).cost(sum_cost(&infos)))
            }
            operators::CONDITIONAL => {
                let infos = self.walk_args("?:", args, 3, at)?;
                self.expect_bool(&infos[0], "?:", at)?;
                let (a, b) = (&infos[1], &infos[2]);
                Ok(Info {
                    size: a.size.max(b.size),
                    depth: max_depth(a.depth, b.depth),
                    hops: a.hops.max(b.hops),
                    ..Info::of(a.ty.join(&b.ty))
                }
                .cost(sum_cost(&infos)))
            }
            operators::INDEX => self.index(args, at),
            operators::IN => self.contains(args, at),
            operators::OPT_INDEX | operators::OPT_SELECT => {
                Err(self.error(at, "optional values are not supported"))
            }
            "size" => {
                let infos = self.walk_args(name, args, 1, at)?;
                self.expect_sized(&infos[0], at)?;
                Ok(Info::of(Ty::Int).cost(sum_cost(&infos)))
            }
            "matches" => {
                let infos = self.walk_args(name, args, 2, at)?;
                self.string_args(name, &infos, at)?;
                self.regex(&infos[1], at)?;
                Ok(Info::of(Ty::Bool).cost(sum_cost(&infos)))
            }
            "string" | "int" | "uint" | "double" | "bytes" | "timestamp" | "duration" => {
                // The evaluation wraps the argument of `string()` and
                // `bytes()` in one more call; see `eval::meter`.
                let metered = matches!(name, "string" | "bytes");
                self.depth += u32::from(metered);
                let infos = self.walk_args(name, args, 1, at)?;
                self.depth -= u32::from(metered);
                let (ty, from): (Ty, &[&str]) = match name {
                    "string" => (
                        Ty::String,
                        &[
                            "bool",
                            "int",
                            "uint",
                            "double",
                            "string",
                            "bytes",
                            "timestamp",
                            "duration",
                        ],
                    ),
                    "int" => (Ty::Int, &["int", "uint", "double", "string", "timestamp"]),
                    "uint" => (Ty::UInt, &["int", "uint", "double", "string"]),
                    "double" => (Ty::Double, &["int", "uint", "double", "string"]),
                    "bytes" => (Ty::Bytes, &["string", "bytes"]),
                    "timestamp" => (Ty::Timestamp, &["int", "string", "timestamp"]),
                    _ => (Ty::Duration, &["string", "duration"]),
                };
                // The conversions of the `cel` crate; another type fails at
                // run time.
                let arg = infos[0].ty.name();
                if infos[0].ty != Ty::Dyn && !from.contains(&arg.as_str()) {
                    return Err(self.error(
                        at,
                        format!("{name}() takes a {}, not a {arg}", from.join(", a ")),
                    ));
                }
                Ok(Info::of(ty).cost(sum_cost(&infos)))
            }
            "max" | "min" => {
                if args.is_empty() {
                    return Err(self.error(at, format!("{name}() takes 1 or more arguments")));
                }
                let infos = args
                    .iter()
                    .map(|arg| self.walk(arg, at))
                    .collect::<Checking<Vec<_>>>()?;
                let extra = if infos.len() == 1 { infos[0].size } else { 0 };
                Ok(Info::of(Ty::Dyn).cost(sum_cost(&infos).saturating_add(extra)))
            }
            "type" | "dyn" => Err(self.error(at, format!("{name}() is not supported"))),
            "has" => Err(self.error(at, "has() takes one field selection")),
            "all" | "exists" | "exists_one" | "existsOne" | "map" | "filter" => Err(self.error(
                at,
                format!("{name}() is a macro on a list: list.{name}(x, …)"),
            )),
            _ => {
                if let Some(builtin) = Builtin::of(name) {
                    return self.builtin(builtin, args, at);
                }
                if let Some(function) = self.pack.iter().find(|f| f.name == name).cloned() {
                    return self.pack_call(&function, args, at);
                }
                Err(self.error(at, format!("unknown function {name}()")))
            }
        }
    }

    fn member_call(
        &mut self,
        name: &str,
        target: &IdedExpr,
        args: &[IdedExpr],
        at: u64,
    ) -> Checking<Info> {
        if let Expr::Ident(namespace) = &target.expr
            && !self.scopes.iter().any(|(n, _)| n == namespace)
        {
            if namespace == "optional" {
                return Err(self.error(at, "optional values are not supported"));
            }
            if EXTENSIONS.contains(&namespace.as_str()) {
                return Err(self.error(
                    at,
                    format!("the CEL extension library {namespace} is not supported"),
                ));
            }
        }
        match name {
            "size" | "contains" | "startsWith" | "endsWith" | "matches" => {}
            "all" | "exists" | "exists_one" | "existsOne" | "map" | "filter" => {
                return Err(self.error(at, format!("{name}() takes a variable and an expression")));
            }
            other if Builtin::of(other).is_some() || self.pack.iter().any(|f| f.name == other) => {
                return Err(self.error(at, format!("call {other}() as a function: {other}(x, …)")));
            }
            other => return Err(self.error(at, format!("unknown function {other}()"))),
        }
        let this = self.walk(target, at)?;
        let mut infos = args
            .iter()
            .map(|arg| self.walk(arg, at))
            .collect::<Checking<Vec<_>>>()?;
        let cost = sum_cost(&infos).saturating_add(this.cost);
        if name == "size" {
            if !infos.is_empty() {
                return Err(self.error(at, "size() takes no argument here"));
            }
            self.expect_sized(&this, at)?;
            return Ok(Info::of(Ty::Int).cost(cost));
        }
        if infos.len() != 1 {
            return Err(self.error(at, format!("{name}() takes 1 argument")));
        }
        infos.insert(0, this);
        self.string_args(name, &infos, at)?;
        if name == "matches" {
            self.regex(&infos[1], at)?;
        }
        Ok(Info::of(Ty::Bool).cost(cost))
    }

    fn walk_args(
        &mut self,
        name: &str,
        args: &[IdedExpr],
        count: usize,
        at: u64,
    ) -> Checking<Vec<Info>> {
        if args.len() != count {
            return Err(self.error(
                at,
                format!(
                    "{name}() takes {count} argument{}",
                    if count == 1 { "" } else { "s" }
                ),
            ));
        }
        args.iter().map(|arg| self.walk(arg, at)).collect()
    }

    fn expect_bool(&self, info: &Info, what: &str, at: u64) -> Checking<()> {
        if matches!(info.ty, Ty::Bool | Ty::Dyn) {
            Ok(())
        } else {
            Err(self.error(at, format!("{what} takes a bool, not a {}", info.ty.name())))
        }
    }

    fn expect_sized(&self, info: &Info, at: u64) -> Checking<()> {
        match info.ty {
            Ty::String | Ty::Enum(_) | Ty::Bytes | Ty::List(_) | Ty::Dyn => Ok(()),
            ref ty if ty.is_map_like() => Ok(()),
            ref ty => Err(self.error(at, format!("a {} has no size", ty.name()))),
        }
    }

    fn string_args(&self, name: &str, infos: &[Info], at: u64) -> Checking<()> {
        for info in infos {
            if !(info.ty.is_string() || info.ty == Ty::Dyn) {
                return Err(self.error(
                    at,
                    format!("{name}() takes strings, not a {}", info.ty.name()),
                ));
            }
        }
        Ok(())
    }

    fn regex(&self, info: &Info, at: u64) -> Checking<()> {
        if let Some(Lit::Str(pattern)) = &info.lit
            && let Err(error) = crate::eval::regex(pattern)
        {
            return Err(self.error(at, format!("bad regular expression: {error}")));
        }
        Ok(())
    }

    fn equality(&mut self, args: &[IdedExpr], at: u64) -> Checking<Info> {
        let infos = self.walk_args("==", args, 2, at)?;
        let (a, b) = (&infos[0], &infos[1]);
        if !a.ty.compatible(&b.ty) {
            return Err(self.error(
                at,
                format!("cannot compare a {} with a {}", a.ty.name(), b.ty.name()),
            ));
        }
        self.list_value(a, b, at)?;
        self.list_value(b, a, at)?;
        Ok(Info::of(Ty::Bool).cost(sum_cost(&infos)))
    }

    /// Checks that a list holds a literal that an enum value meets.
    fn list_value(&self, field: &Info, literal: &Info, at: u64) -> Checking<()> {
        if let (Ty::Enum(list), Some(Lit::Str(value))) = (&field.ty, &literal.lit) {
            self.list_has(list, value, at)?;
        }
        Ok(())
    }

    fn list_has(&self, list: &WordRef, value: &str, at: u64) -> Checking<()> {
        if self.words.list_has(list, value) == Some(false) {
            return Err(self.error(at, format!("the list {list} has no value {value:?}")));
        }
        Ok(())
    }

    fn ordering(&mut self, args: &[IdedExpr], at: u64) -> Checking<Info> {
        let infos = self.walk_args("<", args, 2, at)?;
        let (a, b) = (&infos[0], &infos[1]);
        let ordered = |ty: &Ty| {
            ty.is_numeric()
                || ty.is_string()
                || matches!(
                    ty,
                    Ty::Timestamp | Ty::Duration | Ty::Bytes | Ty::Bool | Ty::Dyn
                )
        };
        if !ordered(&a.ty) || !ordered(&b.ty) || !a.ty.compatible(&b.ty) {
            return Err(self.error(
                at,
                format!("cannot order a {} and a {}", a.ty.name(), b.ty.name()),
            ));
        }
        Ok(Info::of(Ty::Bool).cost(sum_cost(&infos)))
    }

    fn arithmetic(&mut self, op: &str, args: &[IdedExpr], at: u64) -> Checking<Info> {
        let infos = self.walk_args(op, args, 2, at)?;
        let (a, b) = (&infos[0], &infos[1]);
        let cost = sum_cost(&infos);
        let numeric = |x: &Ty, y: &Ty| -> Option<Ty> {
            match (x, y) {
                (Ty::Dyn, other) | (other, Ty::Dyn) if other.is_numeric() || *other == Ty::Dyn => {
                    Some(other.clone())
                }
                (x, y) if x == y && x.is_numeric() => Some(x.clone()),
                _ => None,
            }
        };
        let ty = match op {
            operators::ADD => match (&a.ty, &b.ty) {
                (x, y) if x.is_string() && y.is_string() => Some(Ty::String),
                (Ty::Bytes, Ty::Bytes) => Some(Ty::Bytes),
                (Ty::List(x), Ty::List(y)) => Some(Ty::List(Box::new(x.join(y)))),
                (Ty::Timestamp, Ty::Duration) | (Ty::Duration, Ty::Timestamp) => {
                    Some(Ty::Timestamp)
                }
                (Ty::Duration, Ty::Duration) => Some(Ty::Duration),
                (Ty::Dyn, _) | (_, Ty::Dyn) => Some(Ty::Dyn),
                (x, y) => numeric(x, y),
            },
            operators::SUBSTRACT => match (&a.ty, &b.ty) {
                (Ty::Timestamp, Ty::Timestamp) => Some(Ty::Duration),
                (Ty::Timestamp, Ty::Duration) => Some(Ty::Timestamp),
                (Ty::Duration, Ty::Duration) => Some(Ty::Duration),
                (Ty::Dyn, _) | (_, Ty::Dyn) => Some(Ty::Dyn),
                (x, y) => numeric(x, y),
            },
            operators::MODULO => match (&a.ty, &b.ty) {
                (Ty::Double, _) | (_, Ty::Double) => None,
                (x, y) => numeric(x, y),
            },
            _ => numeric(&a.ty, &b.ty),
        };
        let Some(ty) = ty else {
            let hint = if a.ty.is_numeric() && b.ty.is_numeric() {
                "; convert one side with int(), uint() or double()"
            } else {
                ""
            };
            return Err(self.error(
                at,
                format!(
                    "no operator {} for a {} and a {}{hint}",
                    op.trim_matches('_'),
                    a.ty.name(),
                    b.ty.name()
                ),
            ));
        };
        let size = if matches!(ty, Ty::List(_)) {
            a.size.saturating_add(b.size)
        } else {
            1
        };
        Ok(Info {
            size,
            depth: max_depth(a.depth, b.depth),
            hops: a.hops.max(b.hops),
            ..Info::of(ty)
        }
        .cost(cost))
    }

    fn index(&mut self, args: &[IdedExpr], at: u64) -> Checking<Info> {
        let infos = self.walk_args("[]", args, 2, at)?;
        let (container, key) = (&infos[0], &infos[1]);
        let cost = sum_cost(&infos);
        match (&container.ty, &key.ty) {
            (Ty::List(item), Ty::Int | Ty::UInt | Ty::Dyn) => Ok(Info {
                depth: container.depth,
                hops: container.hops,
                ..Info::open((**item).clone())
            }
            .cost(cost)),
            (Ty::Map(value), k) if k.is_string() || *k == Ty::Dyn => {
                Ok(Info::open((**value).clone()).cost(cost))
            }
            (Ty::Record(_) | Ty::Fields(_) | Ty::Params | Ty::Ctx | Ty::Quantity, Ty::String) => {
                match &key.lit {
                    Some(Lit::Str(name)) => {
                        let container = container.clone();
                        let name = name.clone();
                        Ok(self.member(&container, &name, at)?.cost(cost))
                    }
                    _ => Err(self.error(at, "the index of a record must be a string literal")),
                }
            }
            (Ty::Dyn, _) => Ok(Info::open(Ty::Dyn).cost(cost)),
            (c, k) => Err(self.error(
                at,
                format!("cannot index a {} with a {}", c.name(), k.name()),
            )),
        }
    }

    fn contains(&mut self, args: &[IdedExpr], at: u64) -> Checking<Info> {
        let infos = self.walk_args("in", args, 2, at)?;
        let (item, container) = (&infos[0], &infos[1]);
        let cost = sum_cost(&infos).saturating_add(container.size);
        match &container.ty {
            Ty::List(of) => {
                if !item.ty.compatible(of) {
                    return Err(self.error(
                        at,
                        format!("a {} is never in a {}", item.ty.name(), container.ty.name()),
                    ));
                }
                if let Ty::Enum(list) = &item.ty
                    && let Expr::List(literal) = &args[1].expr
                {
                    for element in &literal.elements {
                        if let Expr::Literal(LiteralValue::String(value)) = &element.expr {
                            self.list_has(list, value.inner(), at)?;
                        }
                    }
                }
                if let (Ty::Enum(list), Some(Lit::Str(value))) = (&**of, &item.lit) {
                    self.list_has(list, value, at)?;
                }
            }
            ty if ty.is_map_like() => {
                if !(item.ty.is_string() || item.ty == Ty::Dyn) {
                    return Err(self.error(at, "a map key is a string"));
                }
            }
            Ty::Dyn => {}
            other => {
                return Err(self.error(
                    at,
                    format!("in needs a list or a map, not a {}", other.name()),
                ));
            }
        }
        Ok(Info::of(Ty::Bool).cost(cost))
    }

    /// The record argument of a function of the snapshot. `limit` is the
    /// largest depth of the call.
    fn record_arg(&self, builtin: Builtin, info: &Info, limit: u8, at: u64) -> Checking<RecordArg> {
        let Ty::Record(kind) = &info.ty else {
            return Err(self.error(
                at,
                format!(
                    "{}() takes a record, not a {}",
                    builtin.name(),
                    info.ty.name()
                ),
            ));
        };
        let Some(depth) = info.depth else {
            return Err(self.error(
                at,
                format!(
                    "the record of {}() must be self, a relation call or a variable over one",
                    builtin.name()
                ),
            ));
        };
        if depth + 1 > limit {
            return Err(self.error(
                at,
                format!("relation calls nest at most {MAX_RELATION_DEPTH} deep"),
            ));
        }
        Ok(RecordArg {
            kind: kind.clone(),
            depth: depth + 1,
            hops: info.hops,
        })
    }

    fn literal_text(&self, builtin: Builtin, info: &Info, what: &str, at: u64) -> Checking<String> {
        match &info.lit {
            Some(Lit::Str(text)) => Ok(text.clone()),
            _ => Err(self.error(
                at,
                format!("{}() takes {what} as a string literal", builtin.name()),
            )),
        }
    }

    fn word_literal(&self, builtin: Builtin, info: &Info, at: u64) -> Checking<WordRef> {
        let text = self.literal_text(builtin, info, "a word name 'team/name'", at)?;
        text.parse()
            .map_err(|_| self.error(at, format!("{text:?} is not a word name")))
    }

    /// The field of `'alias.field'`.
    fn path_literal(
        &mut self,
        builtin: Builtin,
        info: &Info,
        kind: Option<&WordRef>,
        at: u64,
    ) -> Checking<(FieldPath, FieldDef)> {
        let text = self.literal_text(builtin, info, "a field path 'alias.field'", at)?;
        let (alias, field) = text
            .split_once('.')
            .ok_or_else(|| self.error(at, format!("{text:?} is not of the form alias.field")))?;
        let word = self.free_alias(kind, alias, at)?;
        let path = FieldPath::new(word, field)
            .map_err(|_| self.error(at, format!("{text:?} is not a field path")))?;
        let def = self.field_def(&path, at)?;
        self.use_field(&path, &def, at)?;
        Ok((path, def))
    }

    fn relation(&mut self, relation: Relation, from: Option<&WordRef>, depth: u8) {
        let call = RelationCall {
            relation,
            from: from.cloned().unwrap_or_else(|| self.env.on.clone()),
            depth,
        };
        if !self.relations.contains(&call) {
            self.relations.push(call);
        }
    }

    fn read(&mut self, kind: Option<&WordRef>) {
        if let Some(kind) = kind
            && !self.reads.contains(kind)
        {
            self.reads.push(kind.clone());
        }
    }

    /// The info of the records that a relation call gives.
    fn records(
        &mut self,
        kind: Option<WordRef>,
        arg: &RecordArg,
        builtin: Builtin,
        list: bool,
        at: u64,
    ) -> Checking<Info> {
        let kind = kind.filter(|kind| self.words.word(kind).is_some());
        if let Some(kind) = &kind {
            self.shape(kind, at)?;
        }
        self.read(kind.as_ref());
        let hops = arg.hops.saturating_add(builtin.hops());
        if hops > IMPACT_HOPS {
            self.impacts_all = true;
        }
        let ty = Ty::Record(kind);
        let info = if list {
            Info::list(ty, builtin.max_size())
        } else {
            Info::of(ty)
        };
        Ok(Info {
            depth: Some(arg.depth),
            hops,
            ..info
        })
    }

    fn kind_word(&self, kind: &WordRef, at: u64) -> Checking<Word> {
        let word = self
            .words
            .word(kind)
            .ok_or_else(|| self.error(at, format!("the word {kind} is unknown")))?;
        match &word.declaration {
            Declaration::Kind(_) => Ok(word.clone()),
            _ => Err(self.error(at, format!("{kind} is not a kind"))),
        }
    }

    fn builtin(&mut self, builtin: Builtin, args: &[IdedExpr], at: u64) -> Checking<Info> {
        let name = builtin.name();
        let infos = self.walk_args(name, args, builtin.args(), at)?;
        let cost = sum_cost(&infos);
        let info = match builtin {
            Builtin::Ref => {
                let arg = self.record_arg(builtin, &infos[0], MAX_RELATION_DEPTH, at)?;
                let (path, def) = self.path_literal(builtin, &infos[1], arg.kind.as_ref(), at)?;
                if def.ty != FieldType::Ref {
                    return Err(self.error(at, format!("{path} is not a ref field")));
                }
                self.relation(Relation::Ref(path), arg.kind.as_ref(), arg.depth);
                self.records(def.target, &arg, builtin, false, at)?
            }
            Builtin::Parent | Builtin::Ancestors => {
                let arg = self.record_arg(builtin, &infos[0], MAX_RELATION_DEPTH, at)?;
                let target = match &arg.kind {
                    Some(kind) if builtin == Builtin::Parent => {
                        parent_field(self.words, kind).and_then(|(_, def)| def.target)
                    }
                    _ => None,
                };
                self.relation(Relation::Parent, arg.kind.as_ref(), arg.depth);
                self.records(target, &arg, builtin, builtin == Builtin::Ancestors, at)?
            }
            Builtin::Children => {
                let arg = self.record_arg(builtin, &infos[0], MAX_RELATION_DEPTH, at)?;
                let kind = self.word_literal(builtin, &infos[1], at)?;
                self.kind_word(&kind, at)?;
                if parent_field(self.words, &kind).is_none() {
                    return Err(self.error(at, format!("{kind} has no parent field")));
                }
                self.relation(
                    Relation::Children(kind.clone()),
                    arg.kind.as_ref(),
                    arg.depth,
                );
                self.records(Some(kind), &arg, builtin, true, at)?
            }
            Builtin::Backrefs => {
                let arg = self.record_arg(builtin, &infos[0], MAX_RELATION_DEPTH, at)?;
                let (path, def) = self.path_literal(builtin, &infos[1], None, at)?;
                if def.ty != FieldType::Ref {
                    return Err(self.error(at, format!("{path} is not a ref field")));
                }
                let word = WordRef::local(path.word.clone());
                let kind = matches!(
                    self.words.word(&word).map(|w| &w.declaration),
                    Some(Declaration::Kind(_))
                )
                .then_some(word);
                self.relation(Relation::Backrefs(path), arg.kind.as_ref(), arg.depth);
                self.records(kind, &arg, builtin, true, at)?
            }
            Builtin::Edges => {
                let arg = self.record_arg(builtin, &infos[0], MAX_RELATION_DEPTH, at)?;
                let kind = self.word_literal(builtin, &infos[1], at)?;
                let word = self.kind_word(&kind, at)?;
                if edge_ends(&word).is_none() {
                    return Err(
                        self.error(at, format!("{kind} is not an edge kind with ends a and b"))
                    );
                }
                self.relation(Relation::Edges(kind.clone()), arg.kind.as_ref(), arg.depth);
                self.records(Some(kind), &arg, builtin, true, at)?
            }
            Builtin::Peer => {
                let edge = self.record_arg(builtin, &infos[0], MAX_RELATION_DEPTH, at)?;
                if !matches!(infos[1].ty, Ty::Record(_) | Ty::Dyn) {
                    return Err(self.error(at, "peer() takes an edge and a record"));
                }
                if let Some(kind) = &edge.kind
                    && edge_ends(&self.kind_word(kind, at)?).is_none()
                {
                    return Err(self.error(at, format!("{kind} is not an edge kind")));
                }
                self.relation(Relation::Ends, edge.kind.as_ref(), edge.depth);
                self.records(None, &edge, builtin, false, at)?
            }
            Builtin::Members | Builtin::Groups => {
                let arg = self.record_arg(builtin, &infos[0], MAX_RELATION_DEPTH, at)?;
                let relation = if builtin == Builtin::Members {
                    Relation::Members
                } else {
                    Relation::Groups
                };
                self.relation(relation, arg.kind.as_ref(), arg.depth);
                self.records(None, &arg, builtin, true, at)?
            }
            Builtin::Find => self.find(&infos, at)?,
            Builtin::Observed | Builtin::Drift => {
                let arg = self.record_arg(builtin, &infos[0], MAX_VALUE_DEPTH, at)?;
                let (path, def) = self.path_literal(builtin, &infos[1], arg.kind.as_ref(), at)?;
                let wanted = if builtin == Builtin::Drift {
                    def.mode == Mode::Both
                } else {
                    def.mode != Mode::Intended
                };
                if !wanted {
                    return Err(self.error(
                        at,
                        format!(
                            "{path} has mode {}; {name}() needs {}",
                            def.mode,
                            if builtin == Builtin::Drift {
                                "both"
                            } else {
                                "observed or both"
                            }
                        ),
                    ));
                }
                self.relation(Relation::Observed(path), arg.kind.as_ref(), arg.depth);
                if builtin == Builtin::Drift {
                    Info::of(Ty::Bool)
                } else {
                    Info::of(Ty::Map(Box::new(Ty::Dyn)))
                }
            }
            Builtin::Estimate => {
                let Ty::Record(kind) = &infos[0].ty else {
                    return Err(self.error(at, "estimate() takes a record"));
                };
                let kind = kind.clone();
                self.path_literal(builtin, &infos[1], kind.as_ref(), at)?;
                Info::of(Ty::Bool)
            }
            Builtin::Passes => {
                if self.env.usage == Usage::Profile {
                    return Err(self.error(at, "passes() is not allowed in a profile"));
                }
                let arg = self.record_arg(builtin, &infos[0], MAX_VALUE_DEPTH, at)?;
                let profile = self.word_literal(builtin, &infos[1], at)?;
                match self.words.word(&profile).map(|w| &w.declaration) {
                    Some(Declaration::Profile(_)) => {}
                    Some(_) => return Err(self.error(at, format!("{profile} is not a profile"))),
                    None => return Err(self.error(at, format!("the word {profile} is unknown"))),
                }
                self.relation(Relation::Passes(profile), arg.kind.as_ref(), arg.depth);
                Info::of(Ty::Bool)
            }
            Builtin::Quantity => {
                if !matches!(infos[0].ty, Ty::Quantity | Ty::Map(_) | Ty::Dyn) {
                    return Err(self.error(at, "quantity() takes a quantity value"));
                }
                self.string_args(name, &infos[1..], at)?;
                if let Some(Lit::Str(unit)) = &infos[1].lit
                    && units::dimension(unit).is_none()
                {
                    return Err(self.error(at, format!("unknown unit {unit:?}")));
                }
                Info::of(Ty::Double)
            }
            Builtin::Sum => {
                let ok = matches!(&infos[0].ty, Ty::List(item) if item.is_numeric() || **item == Ty::Dyn)
                    || infos[0].ty == Ty::Dyn;
                if !ok {
                    return Err(self.error(at, "sum() takes a list of numbers"));
                }
                Info::of(Ty::Dyn).cost(infos[0].size)
            }
            Builtin::Lower | Builtin::Upper | Builtin::Trim => {
                self.string_args(name, &infos, at)?;
                Info::of(Ty::String)
            }
            Builtin::Split => {
                self.string_args(name, &infos, at)?;
                Info::list(Ty::String, builtin.max_size())
            }
            Builtin::Join => {
                if !matches!(infos[0].ty, Ty::List(_) | Ty::Dyn) {
                    return Err(self.error(at, "join() takes a list of strings"));
                }
                self.string_args(name, &infos[1..], at)?;
                Info::of(Ty::String).cost(infos[0].size)
            }
            Builtin::InWindow | Builtin::NextWindow => {
                if !matches!(infos[0].ty, Ty::Timestamp | Ty::Dyn) {
                    return Err(self.error(at, format!("{name}() takes a timestamp first")));
                }
                if !matches!(infos[1].ty, Ty::Map(_) | Ty::Dyn) {
                    return Err(self.error(at, format!("{name}() takes a window second")));
                }
                Info::of(if builtin == Builtin::InWindow {
                    Ty::Bool
                } else {
                    Ty::Timestamp
                })
            }
        };
        let extra = info.cost.saturating_sub(1);
        Ok(info.cost(cost.saturating_add(extra)))
    }

    fn find(&mut self, infos: &[Info], at: u64) -> Checking<Info> {
        let builtin = Builtin::Find;
        let kind = self.word_literal(builtin, &infos[0], at)?;
        self.kind_word(&kind, at)?;
        let (path, def) = self.path_literal(builtin, &infos[1], Some(&kind), at)?;
        if def.key.is_none() && def.unique.is_none() {
            return Err(self.error(at, format!("{path} is not a key or a unique field")));
        }
        let value = &infos[2];
        let value = match (&value.lit, &value.self_field, &value.param) {
            (Some(Lit::Str(text)), _, _) => FindValue::Literal(text.clone()),
            (Some(Lit::Other), _, _) => {
                return Err(self.error(at, "a literal value of find() is a string"));
            }
            (_, Some(field), _) => FindValue::Field(field.clone()),
            (_, _, Some(param)) => FindValue::Param(param.clone()),
            _ => {
                return Err(self.error(
                    at,
                    "the value of find() is a literal, a field of self or a member of params",
                ));
            }
        };
        self.relation(
            Relation::Find {
                kind: kind.clone(),
                field: path,
                value,
            },
            None,
            1,
        );
        self.impacts_all = true;
        let arg = RecordArg {
            kind: None,
            depth: 1,
            hops: 0,
        };
        self.records(Some(kind), &arg, builtin, true, at)
    }

    fn pack_call(&mut self, function: &FunctionDef, args: &[IdedExpr], at: u64) -> Checking<Info> {
        let (min, max) = function.args;
        if args.len() < min || args.len() > max {
            return Err(self.error(
                at,
                format!(
                    "{}() takes {}",
                    function.name,
                    if min == max {
                        format!("{min} arguments")
                    } else {
                        format!("{min} to {max} arguments")
                    }
                ),
            ));
        }
        let infos = args
            .iter()
            .map(|arg| self.walk(arg, at))
            .collect::<Checking<Vec<_>>>()?;
        for info in &infos {
            if matches!(info.ty, Ty::Record(_)) && info.depth.is_none() {
                return Err(self.error(
                    at,
                    format!(
                        "the record of {}() must be self, a relation call or a variable over one",
                        function.name
                    ),
                ));
            }
        }
        let size = function.max_result as u64;
        Ok(Info {
            size,
            ..Info::of(Ty::Dyn)
        }
        .cost(sum_cost(&infos).saturating_add(size)))
    }
}

fn literal_info(literal: &LiteralValue) -> Info {
    let (ty, lit) = match literal {
        LiteralValue::Boolean(_) => (Ty::Bool, Lit::Other),
        LiteralValue::Bytes(_) => (Ty::Bytes, Lit::Other),
        LiteralValue::Double(_) => (Ty::Double, Lit::Other),
        LiteralValue::Int(_) => (Ty::Int, Lit::Other),
        LiteralValue::Null => (Ty::Null, Lit::Other),
        LiteralValue::String(text) => (Ty::String, Lit::Str(text.inner().to_owned())),
        LiteralValue::UInt(_) => (Ty::UInt, Lit::Other),
    };
    Info {
        lit: Some(lit),
        ..Info::of(ty)
    }
}

fn sum_cost(infos: &[Info]) -> u64 {
    infos
        .iter()
        .fold(1u64, |total, info| total.saturating_add(info.cost))
}

fn max_depth(a: Option<u8>, b: Option<u8>) -> Option<u8> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

/// The parent field of a kind: the `ref` field with `parent: true`.
pub(crate) fn parent_field(words: &dyn WordLookup, kind: &WordRef) -> Option<(String, FieldDef)> {
    let word = words.word(kind)?;
    word.declaration
        .fields()?
        .iter()
        .find(|(_, def)| def.parent && def.ty == FieldType::Ref)
        .map(|(name, def)| (name.clone(), def.clone()))
}

/// The end fields `a` and `b` of an edge kind.
pub(crate) fn edge_ends(word: &Word) -> Option<(String, String)> {
    use bembel_core::field::End;
    let fields = word.declaration.fields()?;
    let end = |which: End| {
        fields
            .iter()
            .find(|(_, def)| def.end == Some(which) && def.ty == FieldType::Ref)
            .map(|(name, _)| name.clone())
    };
    Some((end(End::A)?, end(End::B)?))
}
