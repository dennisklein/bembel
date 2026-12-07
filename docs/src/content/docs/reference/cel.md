---
title: CEL
description: The supported CEL features and the Bembel functions.
sidebar:
  order: 3
---

Rules, filters and computed fields use CEL. See [rules](/bembel/design/rules/) for the checker, the variables, the rule snapshot and the cost limits.

## Supported features

| Feature | Supported |
|---|---|
| Literals: `int`, `uint`, `double`, `string`, `bytes`, `bool`, `null`, lists, maps | Yes |
| Operators: `+ - * / %`, `== != < <= > >=`, `&& \|\| !`, `? :`, `in`, `[]`, field selection | Yes |
| Macros: `has`, `all`, `exists`, `exists_one`, `map`, `filter` | Yes |
| Functions: `size`, `contains`, `startsWith`, `endsWith`, `matches`, `string`, `int`, `uint`, `double`, `bytes`, `timestamp`, `duration`, `max`, `min` | Yes |
| Timestamp and duration arithmetic and comparison | Yes |
| Protocol buffer message types, `type()` names | No |
| Optional values (`?.`, `optional.of`) | No |
| CEL extension libraries (strings, math, sets, encoders) | No. Bembel functions replace the parts that rules need. |
| CEL type checker | No. The Bembel checker replaces it. |

`matches()` takes the syntax of the Rust `regex` crate. The pattern compiles to at most 10 MiB, and a wide pattern costs more for each byte of the text; see the [cost limits](/bembel/design/rules/#cost-limits).

## Relation functions

A relation function reads other records of the [rule snapshot](/bembel/design/rules/#rule-snapshot). The checker uses the maximum size of a list result for the static cost.

| Function | Returns | Max size |
|---|---|---|
| `ref(r, 'alias.field')` | The record that a `ref` field points to, or `null` | 1 |
| `parent(r)` | The parent record, or `null` | 1 |
| `ancestors(r)` | Parent, grandparent, … | 32 |
| `children(r, 'team/kind')` | Child records of that kind | 1000 |
| `backrefs(r, 'alias.field')` | Records whose `ref` field points to `r` | 1000 |
| `edges(r, 'team/kind')` | Edge records at end `r` | 1000 |
| `peer(edge, r)` | The other end of an edge | 1 |
| `members(group)` | Member records | 1000 |
| `groups(r)` | Group records of `r` | 1000 |
| `find('space:team/kind', 'alias.field', value)` | Records with that value in a key or a unique field | 100 |

## Value, string and window functions

| Function | Returns |
|---|---|
| `observed(r, 'alias.field')` | `{value, source, as_of}` of the effective observed value, or `null` |
| `drift(r, 'alias.field')` | `true` when intended and observed values differ |
| `estimate(r, 'alias.field')` | `true` when the value is an estimate |
| `passes(r, 'team/profile')` | `true` when the record passes the profile. Not allowed inside a profile. A rule of the profile can call `passes()` again, to at most 3 levels; a deeper call fails. |
| `quantity(q, 'unit')` | The value of a `quantity` in that unit, as `double` |
| `sum(list)` | Sum of a list of numbers |
| `lower(s)`, `upper(s)`, `trim(s)` | String |
| `split(s, sep)`, `join(list, sep)` | List, string |
| `inWindow(t, w)` | `true` when time `t` is inside window `w` |
| `nextWindow(t, w)` | Start of the next window after `t` |

## Network pack

The functions take strings in canonical form.

| Function | Returns |
|---|---|
| `isIP(s)`, `isCIDR(s)` | `bool` |
| `ipFamily(s)` | `4` or `6` |
| `cidrContains(c, x)` | `true` when CIDR `c` contains the address or CIDR `x` |
| `cidrOverlaps(a, b)` | `bool` |
| `cidrPrefixLength(c)` | `int` |
| `cidrHost(c, n)` | The `n`-th host address of `c` |

## Physical pack

| Function | Returns |
|---|---|
| `freeUnits(rack, 'front' \| 'rear')` | Free rack units, `int` |
| `largestFreeBlock(rack, 'front' \| 'rear')` | Largest contiguous free units, `int` |

Holds of other branches and change sets count as taken.
