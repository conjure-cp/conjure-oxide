//! Simplified JSON for parameters and solutions.
//!
//! Each matrix axis is encoded separately. A contiguous integer range gives an array.
//! Other axes give objects keyed by the index, using member names for enums.
//! Either form is accepted when reading a matrix with a known index domain.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use anyhow::{Context as _, anyhow, bail};
use conjure_cp::Model;
use conjure_cp::ast::{
    AbstractLiteral, DeclarationPtr, DomainPtr, Field, GroundDomain, Literal, Moo, Name, Range,
};
use serde_json::{Map, Number, Value as JsonValue};

use crate::utils::json::sort_json_object;

/// Render solutions as a JSON array of assignment objects (Conjure `--solutions-in-one-file`).
pub fn solutions_to_simplified_json(
    solutions: &[BTreeMap<Name, Literal>],
) -> anyhow::Result<JsonValue> {
    let mut sorted = solutions.iter().collect::<Vec<_>>();
    sorted.sort_by(|a, b| super::conjure::solution_essence_cmp(a, b));
    solutions_to_simplified_json_in_order(sorted)
}

/// Keep improving solutions in the order reported by the solver.
pub fn solutions_to_simplified_json_in_order<'a>(
    solutions: impl IntoIterator<Item = &'a BTreeMap<Name, Literal>>,
) -> anyhow::Result<JsonValue> {
    solutions
        .into_iter()
        .map(solution_to_simplified_json)
        .collect::<anyhow::Result<Vec<_>>>()
        .map(JsonValue::Array)
}

/// Pretty-print solutions in Conjure's simplified JSON layout.
pub fn solutions_to_simplified_json_string(
    solutions: &[BTreeMap<Name, Literal>],
) -> anyhow::Result<String> {
    let value = solutions_to_simplified_json(solutions)?;
    Ok(format!("{}\n", serde_json::to_string_pretty(&value)?))
}

/// Parse a Conjure-style solutions JSON document (array, or a single object).
pub fn solutions_from_simplified_json(
    value: &JsonValue,
    domains: &BTreeMap<Name, DomainPtr>,
) -> anyhow::Result<Vec<BTreeMap<Name, Literal>>> {
    match value {
        JsonValue::Array(items) => items
            .iter()
            .map(|item| solution_from_simplified_json(item, domains))
            .collect(),
        JsonValue::Object(_) => Ok(vec![solution_from_simplified_json(value, domains)?]),
        _ => bail!("expected a JSON array or object of solutions"),
    }
}

/// Parse solutions JSON text.
pub fn solutions_from_simplified_json_str(
    text: &str,
    domains: &BTreeMap<Name, DomainPtr>,
) -> anyhow::Result<Vec<BTreeMap<Name, Literal>>> {
    let value: JsonValue = serde_json::from_str(text).context("parsing solutions JSON")?;
    solutions_from_simplified_json(&value, domains)
}

/// Render a single assignment as a simplified JSON object.
pub fn solution_to_simplified_json(
    solution: &BTreeMap<Name, Literal>,
) -> anyhow::Result<JsonValue> {
    let mut object = Map::new();
    for (name, value) in solution {
        object.insert(name.to_string(), literal_to_simplified_json(value)?);
    }
    Ok(sort_json_object(&JsonValue::Object(object), false))
}

/// Parse a single assignment object.
pub fn solution_from_simplified_json(
    value: &JsonValue,
    domains: &BTreeMap<Name, DomainPtr>,
) -> anyhow::Result<BTreeMap<Name, Literal>> {
    let object = value
        .as_object()
        .ok_or_else(|| anyhow!("each solution must be a JSON object"))?;
    let mut solution = BTreeMap::new();
    for (name, json_value) in object {
        let name = Name::user(name.as_str());
        let domain = domains.get(&name);
        let literal = literal_from_simplified_json(json_value, domain)
            .with_context(|| format!("parsing value for `{name}`"))?;
        solution.insert(name, literal);
    }
    Ok(solution)
}

/// Render a parameter file as a single simplified JSON object.
pub fn params_to_simplified_json(params: &BTreeMap<Name, Literal>) -> anyhow::Result<JsonValue> {
    solution_to_simplified_json(params)
}

/// Parse a parameter JSON object using given domains from the problem model.
pub fn params_from_simplified_json(
    value: &JsonValue,
    given_domains: &BTreeMap<Name, DomainPtr>,
) -> anyhow::Result<BTreeMap<Name, Literal>> {
    solution_from_simplified_json(value, given_domains)
}

/// Parse parameter JSON text.
pub fn params_from_simplified_json_str(
    text: &str,
    given_domains: &BTreeMap<Name, DomainPtr>,
) -> anyhow::Result<BTreeMap<Name, Literal>> {
    let value: JsonValue = serde_json::from_str(text).context("parsing parameter JSON")?;
    params_from_simplified_json(&value, given_domains)
}

/// Decode JSON givens in domain dependency order, independently of object key order.
pub fn instantiate_json_parameters(mut problem: Model, text: &str) -> anyhow::Result<Model> {
    let json: JsonValue = serde_json::from_str(text).context("parsing parameter JSON")?;
    let object = json
        .as_object()
        .ok_or_else(|| anyhow!("expected a parameter JSON object"))?;
    conjure_cp::instantiate::instantiate_enum_types(&mut problem, |name| {
        let members = object
            .get(&name.to_string())
            .and_then(JsonValue::as_array)
            .ok_or_else(|| anyhow!("Expected an array of member names for enum `{name}`"))?;
        members
            .iter()
            .map(|member| {
                let spelling = member
                    .as_str()
                    .filter(|s| conjure_cp::parse::tree_sitter::util::is_identifier(s))
                    .ok_or_else(|| anyhow!("Invalid member {member} for enum `{name}`"))?;
                Ok(Name::user(spelling))
            })
            .collect()
    })?;
    conjure_cp::instantiate::instantiate_model_with(problem, |name, domain| {
        let value = object
            .get(&name.to_string())
            .ok_or_else(|| anyhow!("Missing JSON parameter `{name}`"))?;
        literal_from_simplified_json_with_ground(value, domain)
            .map(Into::into)
            .with_context(|| format!("parsing value for `{name}`"))
    })
}

/// Encode a literal in Conjure's simplified JSON format.
pub fn literal_to_simplified_json(literal: &Literal) -> anyhow::Result<JsonValue> {
    match literal {
        Literal::Unnamed(_) => Ok(JsonValue::String(literal.to_string())),
        Literal::EnumVariant(member) => Ok(JsonValue::String(member.name().to_string())),
        Literal::Bool(b) => Ok(JsonValue::Bool(*b)),
        Literal::Int(i) => Ok(JsonValue::Number(Number::from(*i))),
        Literal::AbstractLiteral(abs) => abstract_literal_to_simplified_json(abs),
    }
}

fn abstract_literal_to_simplified_json(
    abs: &AbstractLiteral<Literal>,
) -> anyhow::Result<JsonValue> {
    match abs {
        AbstractLiteral::Set(elems) | AbstractLiteral::MSet(elems) => elems_as_json_array(elems),
        AbstractLiteral::Tuple(elems) | AbstractLiteral::Sequence(elems) => {
            elems_as_json_array(elems)
        }
        AbstractLiteral::Record(fields) => {
            let mut object = Map::new();
            for field in fields {
                object.insert(
                    field.name.to_string(),
                    literal_to_simplified_json(&field.value)?,
                );
            }
            Ok(JsonValue::Object(object))
        }
        AbstractLiteral::Variant(field) => {
            let mut object = Map::new();
            object.insert(
                field.name.to_string(),
                literal_to_simplified_json(&field.value)?,
            );
            Ok(JsonValue::Object(object))
        }
        AbstractLiteral::Matrix(elems, index_domain) => {
            matrix_to_simplified_json(elems, index_domain.as_ref())
        }
        AbstractLiteral::Function(pairs) => function_to_simplified_json(pairs),
        AbstractLiteral::Relation(rows) => {
            let mut items = Vec::with_capacity(rows.len());
            for row in rows {
                items.push(elems_as_json_array(row)?);
            }
            Ok(JsonValue::Array(items))
        }
        AbstractLiteral::Partition(parts) => {
            let mut items = Vec::with_capacity(parts.len());
            for part in parts {
                items.push(elems_as_json_array(part)?);
            }
            Ok(JsonValue::Array(items))
        }
        AbstractLiteral::Permutation(cycles) => {
            let mut items = Vec::with_capacity(cycles.len());
            for cycle in cycles {
                items.push(elems_as_json_array(cycle)?);
            }
            Ok(JsonValue::Array(items))
        }
    }
}

/// Use arrays for contiguous integer ranges and function keys for other axes.
fn matrix_to_simplified_json(
    elems: &[Literal],
    index_domain: &GroundDomain,
) -> anyhow::Result<JsonValue> {
    if let GroundDomain::Int(ranges, _) = index_domain
        && (elems.is_empty() || Range::is_contiguous(ranges))
    {
        return elems_as_json_array(elems);
    }
    if index_domain.length()? != elems.len() as u64 {
        bail!(
            "matrix indexed by {index_domain} has {} entries",
            elems.len()
        );
    }
    dictionary_from_pairs(index_domain.values()?.zip(elems.iter().cloned()))
}

fn function_to_simplified_json(pairs: &[(Literal, Literal)]) -> anyhow::Result<JsonValue> {
    dictionary_from_pairs(pairs.iter().cloned())
}

fn dictionary_from_pairs(
    pairs: impl IntoIterator<Item = (Literal, Literal)>,
) -> anyhow::Result<JsonValue> {
    let mut object_entries = Vec::new();
    let mut array_entries = Vec::new();
    let mut all_keys_ok = true;

    for (key, value) in pairs {
        let key_json = literal_to_simplified_json(&key)?;
        let value_json = literal_to_simplified_json(&value)?;
        array_entries.push(JsonValue::Array(vec![key_json.clone(), value_json.clone()]));
        match &key_json {
            JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => {
                object_entries.push((json_key_string(&key_json)?, value_json));
            }
            _ => {
                all_keys_ok = false;
            }
        }
    }

    if all_keys_ok {
        Ok(JsonValue::Object(object_entries.into_iter().collect()))
    } else {
        Ok(JsonValue::Array(array_entries))
    }
}

fn elems_as_json_array(elems: &[Literal]) -> anyhow::Result<JsonValue> {
    let mut items = Vec::with_capacity(elems.len());
    for elem in elems {
        items.push(literal_to_simplified_json(elem)?);
    }
    Ok(JsonValue::Array(items))
}

fn json_key_string(value: &JsonValue) -> anyhow::Result<String> {
    match value {
        JsonValue::Bool(b) => Ok(b.to_string()),
        JsonValue::Number(n) => Ok(n.to_string()),
        JsonValue::String(s) => Ok(s.clone()),
        _ => bail!("JSON object keys must be bool, number, or string"),
    }
}

/// Decode a simplified JSON value, using `domain` to disambiguate arrays and objects.
pub fn literal_from_simplified_json(
    value: &JsonValue,
    domain: Option<&DomainPtr>,
) -> anyhow::Result<Literal> {
    if let Some(domain) = domain {
        if let Some(ground) = domain.as_ground() {
            return literal_from_simplified_json_with_ground(value, ground);
        }
        // Domain lettings (e.g. `find x : R`) are unresolved until resolved through the symbol
        // table; resolve them so records/sets/etc. are not misread as matrices.
        if let Ok(ground) = domain.resolve() {
            return literal_from_simplified_json_with_ground(value, ground.as_ref());
        }
    }
    literal_from_simplified_json_unguided(value)
}

/// Resolve an enum or unnamed member, respecting its carrier and any restricted ranges.
fn member_from_name(name: &str, domain: &GroundDomain) -> anyhow::Result<Literal> {
    if let GroundDomain::UnnamedType(ty) = domain {
        let value = name
            .rsplit_once('_')
            .and_then(|(_, ordinal)| ordinal.parse::<u32>().ok())
            .filter(|n| (1..=ty.size).contains(n))
            .ok_or_else(|| anyhow!("Invalid member `{name}` of {}", ty.name))?;
        let member = Literal::Unnamed(conjure_cp::ast::unnamed::UnnamedValue {
            ty: ty.clone(),
            value,
        });
        if member.to_string() != name {
            bail!("`{name}` is not a member of {}", ty.name);
        }
        return Ok(member);
    }
    let key = Name::user(name);
    domain
        .values()?
        .find(|v| matches!(v, Literal::EnumVariant(member) if member.name() == &key))
        .ok_or_else(|| anyhow!("`{name}` is not a member of {domain}"))
}

/// Decode a value using its declared type, including nested collection domains.
fn literal_from_simplified_json_with_ground(
    value: &JsonValue,
    domain: &GroundDomain,
) -> anyhow::Result<Literal> {
    match domain {
        GroundDomain::EnumeratedType(..) | GroundDomain::UnnamedType(_) => {
            let name = value
                .as_str()
                .ok_or_else(|| anyhow!("expected a member name for {domain}"))?;
            member_from_name(name, domain)
        }
        GroundDomain::Empty(_) => bail!("cannot parse a value for an empty domain"),
        GroundDomain::Bool => match value {
            JsonValue::Bool(b) => Ok(Literal::Bool(*b)),
            JsonValue::Number(n) => match n.as_i64() {
                Some(1) => Ok(Literal::Bool(true)),
                Some(0) => Ok(Literal::Bool(false)),
                _ => bail!("expected a boolean"),
            },
            _ => bail!("expected a boolean"),
        },
        GroundDomain::Int(_, _) => Ok(Literal::Int(json_to_i32(value)?)),
        GroundDomain::Tuple(inners, _) => {
            let JsonValue::Array(items) = value else {
                bail!("expected a JSON array for a tuple");
            };
            if items.len() != inners.len() {
                bail!(
                    "tuple arity mismatch: expected {}, got {}",
                    inners.len(),
                    items.len()
                );
            }
            let mut elems = Vec::with_capacity(items.len());
            for (item, inner) in items.iter().zip(inners) {
                elems.push(literal_from_simplified_json_with_ground(item, inner)?);
            }
            Ok(Literal::AbstractLiteral(AbstractLiteral::Tuple(elems)))
        }
        GroundDomain::Record(fields, _) => {
            let JsonValue::Object(object) = value else {
                bail!("expected a JSON object for a record");
            };
            let mut entries = Vec::with_capacity(fields.len());
            for field in fields {
                let key = field.name.to_string();
                let Some(item) = object.get(&key) else {
                    bail!("missing record field `{key}`");
                };
                entries.push(Field {
                    name: field.name.clone(),
                    value: literal_from_simplified_json_with_ground(item, field.value.as_ref())?,
                });
            }
            if object.len() != fields.len()
                && let Some(key) = object
                    .keys()
                    .find(|key| !fields.iter().any(|field| field.name.to_string() == **key))
            {
                bail!("unknown record field `{key}`");
            }
            Ok(Literal::AbstractLiteral(AbstractLiteral::Record(entries)))
        }
        GroundDomain::Variant(fields, _) => {
            let JsonValue::Object(object) = value else {
                bail!("expected a JSON object for a variant");
            };
            if object.len() != 1 {
                bail!(
                    "variant value must contain exactly one alternative, got {}",
                    object.len()
                );
            }
            let (key, item) = object.iter().next().expect("object has one entry");
            let field = fields
                .iter()
                .find(|field| field.name.to_string() == *key)
                .ok_or_else(|| anyhow!("unknown variant alternative `{key}`"))?;
            Ok(Literal::AbstractLiteral(AbstractLiteral::Variant(
                Moo::new(Field {
                    name: field.name.clone(),
                    value: literal_from_simplified_json_with_ground(item, field.value.as_ref())?,
                }),
            )))
        }
        GroundDomain::Matrix(inner, index_domains, _) => {
            matrix_from_simplified_json(value, inner.as_ref(), index_domains)
        }
        GroundDomain::Sequence(_, inner) => match value {
            JsonValue::Array(items) => {
                let mut elems = Vec::with_capacity(items.len());
                for item in items {
                    elems.push(literal_from_simplified_json_with_ground(item, inner)?);
                }
                Ok(Literal::AbstractLiteral(AbstractLiteral::Sequence(elems)))
            }
            JsonValue::Object(object) => sequence_from_object(object, inner),
            _ => bail!("expected a JSON array for a sequence"),
        },
        GroundDomain::Set(_, inner) => {
            let JsonValue::Array(items) = value else {
                bail!("expected a JSON array for a set");
            };
            let mut elems = Vec::with_capacity(items.len());
            for item in items {
                elems.push(literal_from_simplified_json_with_ground(item, inner)?);
            }
            Ok(Literal::AbstractLiteral(AbstractLiteral::Set(elems)))
        }
        GroundDomain::MSet(_, inner) => {
            let JsonValue::Array(items) = value else {
                bail!("expected a JSON array for a multiset");
            };
            let mut elems = Vec::with_capacity(items.len());
            for item in items {
                elems.push(literal_from_simplified_json_with_ground(item, inner)?);
            }
            Ok(Literal::AbstractLiteral(AbstractLiteral::MSet(elems)))
        }
        GroundDomain::Function(_, from, to) => {
            function_from_simplified_json(value, from.as_ref(), to.as_ref())
        }
        GroundDomain::Relation(_, inner_doms) => relation_from_simplified_json(value, inner_doms),
        GroundDomain::Partition(_, inner) => partition_from_simplified_json(value, inner),
        GroundDomain::Permutation(_, inner) => permutation_from_simplified_json(value, inner),
    }
}

fn partition_from_simplified_json(
    value: &JsonValue,
    inner: &GroundDomain,
) -> anyhow::Result<Literal> {
    let JsonValue::Array(items) = value else {
        bail!("expected a JSON array for a partition");
    };
    let mut parts = Vec::with_capacity(items.len());
    for item in items {
        let JsonValue::Array(elems) = item else {
            bail!("expected a JSON array for a partition part");
        };
        let mut part = Vec::with_capacity(elems.len());
        for elem in elems {
            part.push(literal_from_simplified_json_with_ground(elem, inner)?);
        }
        parts.push(part);
    }
    Ok(Literal::AbstractLiteral(AbstractLiteral::Partition(parts)))
}

fn permutation_from_simplified_json(
    value: &JsonValue,
    inner: &GroundDomain,
) -> anyhow::Result<Literal> {
    let JsonValue::Array(items) = value else {
        bail!("expected a JSON array for a permutation");
    };
    let mut cycles = Vec::with_capacity(items.len());
    for item in items {
        let JsonValue::Array(elems) = item else {
            bail!("expected a JSON array for a permutation cycle");
        };
        let mut cycle = Vec::with_capacity(elems.len());
        for elem in elems {
            cycle.push(literal_from_simplified_json_with_ground(elem, inner)?);
        }
        cycles.push(cycle);
    }
    Ok(Literal::AbstractLiteral(AbstractLiteral::Permutation(
        cycles,
    )))
}

fn relation_from_simplified_json(
    value: &JsonValue,
    inner_doms: &[Moo<GroundDomain>],
) -> anyhow::Result<Literal> {
    let JsonValue::Array(items) = value else {
        bail!("expected a JSON array for a relation");
    };
    let mut tuples = Vec::with_capacity(items.len());
    for item in items {
        let JsonValue::Array(fields) = item else {
            bail!("expected a JSON array for a relation tuple");
        };
        if fields.len() != inner_doms.len() {
            bail!(
                "relation tuple arity mismatch: expected {}, got {}",
                inner_doms.len(),
                fields.len()
            );
        }
        let mut tuple = Vec::with_capacity(fields.len());
        for (field, dom) in fields.iter().zip(inner_doms) {
            tuple.push(literal_from_simplified_json_with_ground(field, dom)?);
        }
        tuples.push(tuple);
    }
    Ok(Literal::AbstractLiteral(AbstractLiteral::Relation(tuples)))
}

/// Read either matrix encoding in domain order, restoring each axis from its declaration.
fn matrix_from_simplified_json(
    value: &JsonValue,
    inner: &GroundDomain,
    index_domains: &[Moo<GroundDomain>],
) -> anyhow::Result<Literal> {
    let (axis, rest) = index_domains
        .split_first()
        .ok_or_else(|| anyhow!("matrix domain has no index domains"))?;
    let elem_domain = if rest.is_empty() {
        inner.clone()
    } else {
        GroundDomain::Matrix(Moo::new(inner.clone()), rest.to_vec(), None)
    };
    let decode = |item: &JsonValue| literal_from_simplified_json_with_ground(item, &elem_domain);
    let finite = axis.is_finite();
    let check_length = |count: usize| -> anyhow::Result<()> {
        if finite {
            let expected = axis.length()?;
            if count as u64 != expected {
                bail!("matrix indexed by {axis} needs {expected} entries, got {count}");
            }
        }
        Ok(())
    };

    let (elems, axis) = match value {
        JsonValue::Array(items) => {
            check_length(items.len())?;
            let axis = if finite {
                axis.clone()
            } else {
                let n = i32::try_from(items.len()).context("matrix too large")?;
                GroundDomain::Int(vec![Range::Bounded(1, n)], None).into()
            };
            let elems = items.iter().map(decode).collect::<anyhow::Result<_>>()?;
            (elems, axis)
        }
        JsonValue::Object(object) => {
            check_length(object.len())?;
            let axis = if finite {
                axis.clone()
            } else {
                let keys = object
                    .keys()
                    .map(|key| key.parse::<i32>())
                    .collect::<Result<Vec<_>, _>>()
                    .context("expected integer matrix indices")?;
                infer_int_index_domain(&keys).into()
            };
            let mut elems = Vec::with_capacity(object.len());
            for index in axis.values()? {
                let key = json_key_string(&literal_to_simplified_json(&index)?)?;
                let item = object
                    .get(&key)
                    .ok_or_else(|| anyhow!("matrix indexed by {axis} is missing index `{key}`"))?;
                elems.push(decode(item)?);
            }
            (elems, axis)
        }
        _ => bail!("expected a JSON object or array for a matrix"),
    };
    Ok(Literal::AbstractLiteral(AbstractLiteral::Matrix(
        elems, axis,
    )))
}

/// Infer the integer axis of a matrix with no declared bounds.
fn infer_int_index_domain(keys: &[i32]) -> GroundDomain {
    if keys.is_empty() {
        return GroundDomain::Int(vec![], None);
    }
    let mut ints = keys.to_vec();
    ints.sort_unstable();
    let min = ints[0];
    let max = *ints.last().expect("non-empty");
    if i64::from(max) - i64::from(min) + 1 == ints.len() as i64 {
        GroundDomain::Int(vec![Range::Bounded(min, max)], None)
    } else {
        GroundDomain::Int(ints.into_iter().map(Range::Single).collect(), None)
    }
}

/// Decode a JSON object key for a function argument.
fn index_key_to_literal(key: &str, index_domain: &GroundDomain) -> anyhow::Result<Literal> {
    match index_domain {
        GroundDomain::EnumeratedType(..) | GroundDomain::UnnamedType(_) => {
            member_from_name(key, index_domain)
        }
        GroundDomain::Bool => match key {
            "false" => Ok(Literal::Bool(false)),
            "true" => Ok(Literal::Bool(true)),
            _ => bail!("expected boolean function key"),
        },
        _ => Ok(Literal::Int(key.parse::<i32>().with_context(|| {
            format!("expected integer function key, got `{key}`")
        })?)),
    }
}

/// Object keys name the positions of a sequence, starting at one.
fn sequence_from_object(
    object: &Map<String, JsonValue>,
    inner: &GroundDomain,
) -> anyhow::Result<Literal> {
    let mut elems = Vec::with_capacity(object.len());
    for index in 1..=object.len() {
        let item = object
            .get(&index.to_string())
            .ok_or_else(|| anyhow!("missing sequence index `{index}`"))?;
        elems.push(literal_from_simplified_json_with_ground(item, inner)?);
    }
    Ok(Literal::AbstractLiteral(AbstractLiteral::Sequence(elems)))
}

fn function_from_simplified_json(
    value: &JsonValue,
    from: &GroundDomain,
    to: &GroundDomain,
) -> anyhow::Result<Literal> {
    match value {
        JsonValue::Object(object) => {
            let mut pairs = Vec::with_capacity(object.len());
            for (key, item) in object {
                let domain_key = index_key_to_literal(key, from)?;
                let mapped = literal_from_simplified_json_with_ground(item, to)?;
                pairs.push((domain_key, mapped));
            }
            Ok(Literal::AbstractLiteral(AbstractLiteral::Function(pairs)))
        }
        JsonValue::Array(items) => {
            let mut pairs = Vec::with_capacity(items.len());
            for item in items {
                let JsonValue::Array(pair) = item else {
                    bail!("function array entries must be [from, to] pairs");
                };
                if pair.len() != 2 {
                    bail!("function array entries must be [from, to] pairs");
                }
                pairs.push((
                    literal_from_simplified_json_with_ground(&pair[0], from)?,
                    literal_from_simplified_json_with_ground(&pair[1], to)?,
                ));
            }
            Ok(Literal::AbstractLiteral(AbstractLiteral::Function(pairs)))
        }
        _ => bail!("expected a JSON object or array for a function"),
    }
}

fn literal_from_simplified_json_unguided(value: &JsonValue) -> anyhow::Result<Literal> {
    match value {
        JsonValue::Bool(b) => Ok(Literal::Bool(*b)),
        JsonValue::Number(_) | JsonValue::String(_) => Ok(Literal::Int(json_to_i32(value)?)),
        JsonValue::Array(items) => {
            let mut elems = Vec::with_capacity(items.len());
            for item in items {
                elems.push(literal_from_simplified_json_unguided(item)?);
            }
            Ok(Literal::AbstractLiteral(AbstractLiteral::Set(elems)))
        }
        JsonValue::Object(object) => {
            let all_int_keys = object.keys().all(|key| key.parse::<i32>().is_ok());
            if all_int_keys {
                let mut pairs = Vec::with_capacity(object.len());
                for (key, item) in object {
                    let index: i32 = key.parse().with_context(|| {
                        format!("unguided object key `{key}` is not an integer")
                    })?;
                    pairs.push((index, literal_from_simplified_json_unguided(item)?));
                }
                pairs.sort_by_key(|(i, _)| *i);
                let keys: Vec<i32> = pairs.iter().map(|(i, _)| *i).collect();
                let elems: Vec<_> = pairs.into_iter().map(|(_, v)| v).collect();
                return Ok(Literal::AbstractLiteral(AbstractLiteral::Matrix(
                    elems,
                    infer_int_index_domain(&keys).into(),
                )));
            }

            // Non-integer keys: treat as a record (Conjure simplified JSON).
            let mut entries = Vec::with_capacity(object.len());
            for (key, item) in object {
                entries.push(Field {
                    name: Name::user(key.as_str()),
                    value: literal_from_simplified_json_unguided(item)?,
                });
            }
            entries.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(Literal::AbstractLiteral(AbstractLiteral::Record(entries)))
        }
        JsonValue::Null => bail!("null is not a valid Essence literal"),
    }
}

fn json_to_i32(value: &JsonValue) -> anyhow::Result<i32> {
    match value {
        JsonValue::Number(n) => n
            .as_i64()
            .and_then(|i| i32::try_from(i).ok())
            .ok_or_else(|| anyhow!("expected a 32-bit integer")),
        JsonValue::String(s) => s
            .parse::<i32>()
            .with_context(|| format!("expected an integer string, got `{s}`")),
        _ => bail!("expected an integer"),
    }
}

/// Collect find/given domains from a model for JSON parsing guidance.
pub fn domains_from_model(model: &Model) -> BTreeMap<Name, DomainPtr> {
    let mut domains = BTreeMap::new();
    for (name, decl) in model.symbols().clone().into_iter() {
        if let Some(domain) = decl.domain() {
            domains.insert(name, domain);
        }
    }
    domains
}

/// Build a parameter model of value-lettings from simplified JSON assignments.
pub fn param_model_from_assignments(
    params: BTreeMap<Name, Literal>,
    given_domains: &BTreeMap<Name, DomainPtr>,
    context: std::sync::Arc<std::sync::RwLock<conjure_cp::context::Context<'static>>>,
) -> Model {
    let mut model = Model::new(context);
    for (name, literal) in params {
        let decl = match given_domains.get(&name) {
            Some(domain) => {
                DeclarationPtr::new_value_letting_with_domain(name, literal.into(), domain.clone())
            }
            None => DeclarationPtr::new_value_letting(name, literal.into()),
        };
        model.symbols_mut().update_insert(decl);
    }
    model
}

/// Render pretty JSON with stable key order for golden comparisons.
pub fn canonical_simplified_json_string(value: &JsonValue) -> anyhow::Result<String> {
    let sorted = sort_json_object(value, true);
    Ok(format!("{}\n", serde_json::to_string_pretty(&sorted)?))
}

/// Append pretty JSON to a string buffer.
pub fn write_simplified_json(value: &JsonValue, out: &mut String) -> anyhow::Result<()> {
    write!(out, "{}", serde_json::to_string_pretty(value)?)?;
    out.push('\n');
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use conjure_cp::ast::{Domain, SetAttr};

    fn int_dom(lo: i32, hi: i32) -> DomainPtr {
        Domain::int(vec![Range::Bounded(lo, hi)])
    }

    #[test]
    fn round_trips_scalars_and_set() {
        let mut domains = BTreeMap::new();
        domains.insert(Name::user("x"), int_dom(1, 3));
        domains.insert(
            Name::user("s"),
            Domain::set(SetAttr::<i32>::default(), int_dom(1, 3)),
        );

        let json = serde_json::json!([{"s": [1, 3], "x": 2}]);
        let solutions = solutions_from_simplified_json(&json, &domains).unwrap();
        assert_eq!(solutions.len(), 1);
        assert_eq!(solutions[0].get(&Name::user("x")), Some(&Literal::Int(2)));
        let Literal::AbstractLiteral(AbstractLiteral::Set(elems)) =
            solutions[0].get(&Name::user("s")).unwrap()
        else {
            conjure_cp::bug!("expected set");
        };
        assert_eq!(elems, &vec![Literal::Int(1), Literal::Int(3)]);

        let rendered = solutions_to_simplified_json(&solutions).unwrap();
        let again = solutions_from_simplified_json(&rendered, &domains).unwrap();
        assert_eq!(again, solutions);
    }

    #[test]
    fn round_trips_int_indexed_matrix() {
        let matrix_dom = Domain::matrix(int_dom(1, 3), vec![int_dom(1, 2)]);
        let mut domains = BTreeMap::new();
        domains.insert(Name::user("m"), matrix_dom);

        let json = serde_json::json!([{"m": {"1": 1, "2": 2}}]);
        let solutions = solutions_from_simplified_json(&json, &domains).unwrap();
        let rendered = solutions_to_simplified_json(&solutions).unwrap();
        assert_eq!(rendered, serde_json::json!([{"m":[1,2]}]));
        let again = solutions_from_simplified_json(&rendered, &domains).unwrap();
        assert_eq!(again, solutions);
    }

    #[test]
    fn enum_matrix_round_trip_preserves_the_declared_axis_and_member_type() {
        use conjure_cp::ast::enumerated::{EnumVariant, EnumeratedType};
        let ty = Moo::new(EnumeratedType::new(
            Name::user("E"),
            vec![Name::user("Zulu"), Name::user("Alpha")],
        ));
        let axis = ty.to_domain();
        let m = Name::user("m");
        let domains =
            BTreeMap::from([(m.clone(), Domain::matrix(axis.clone(), vec![axis.clone()]))]);
        let json = serde_json::json!({"m":["Alpha","Zulu"]});
        let params = params_from_simplified_json(&json, &domains).unwrap();
        let Literal::AbstractLiteral(AbstractLiteral::Matrix(elems, index)) = &params[&m] else {
            conjure_cp::bug!("expected a matrix")
        };
        assert_eq!(index.as_ref(), axis.as_ground().unwrap());
        assert_eq!(
            elems,
            &vec![
                Literal::EnumVariant(EnumVariant::new(ty.clone(), 1)),
                Literal::EnumVariant(EnumVariant::new(ty, 0))
            ]
        );
        let named = serde_json::json!({"m":{"Zulu":"Alpha","Alpha":"Zulu"}});
        assert_eq!(params_to_simplified_json(&params).unwrap(), named);
        let solutions = solutions_from_simplified_json(&named, &domains).unwrap();
        assert_eq!(solutions, vec![params]);
        assert_eq!(
            solutions_to_simplified_json(&solutions).unwrap(),
            serde_json::json!([named])
        );
    }

    #[test]
    fn guided_variant_object_parses_as_variant() {
        let mut domains = BTreeMap::new();
        domains.insert(
            Name::user("x"),
            Domain::variant(vec![
                Field {
                    name: Name::user("flag"),
                    value: Domain::bool(),
                },
                Field {
                    name: Name::user("value"),
                    value: int_dom(1, 3),
                },
            ]),
        );

        let json = serde_json::json!([{"x": {"value": 2}}]);
        let solutions = solutions_from_simplified_json(&json, &domains).unwrap();
        let expected = Literal::AbstractLiteral(AbstractLiteral::Variant(Moo::new(Field {
            name: Name::user("value"),
            value: Literal::Int(2),
        })));
        assert_eq!(solutions[0].get(&Name::user("x")), Some(&expected));

        let rendered = solutions_to_simplified_json(&solutions).unwrap();
        assert_eq!(
            solutions_from_simplified_json(&rendered, &domains).unwrap(),
            solutions
        );
    }

    #[test]
    fn unguided_object_with_named_fields_parses_as_record() {
        let json = serde_json::json!({"a": true, "b": 3});
        let literal = literal_from_simplified_json(&json, None).unwrap();
        let Literal::AbstractLiteral(AbstractLiteral::Record(fields)) = literal else {
            conjure_cp::bug!("expected record, got {literal:?}");
        };
        assert_eq!(fields.len(), 2);
        assert_eq!(fields[0].name, Name::user("a"));
        assert_eq!(fields[0].value, Literal::Bool(true));
        assert_eq!(fields[1].name, Name::user("b"));
        assert_eq!(fields[1].value, Literal::Int(3));
    }
}
