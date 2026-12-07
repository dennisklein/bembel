---
title: CEL
description: The supported CEL features and the Bembel functions.
sidebar:
  order: 5
---

Rules, filters and computed fields use CEL. See [rules](/bembel/design/rules/) for the checker, the snapshot, the cost limits and the relation functions.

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
