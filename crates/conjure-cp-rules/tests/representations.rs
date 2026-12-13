use conjure_cp::ast::records::Field;
use conjure_cp::ast::{
    AbstractLiteral, BinaryAttr, Domain, Expression, FuncAttr, GroundDomain, JectivityAttr,
    Literal, MSetAttr, Metadata, Moo, Name, PartialityAttr, PartitionAttr, PermutationAttr,
    Reference, RelAttr, SequenceAttr, SetAttr, SymbolTable,
};
use conjure_cp::representation::{ReprAssignment, ReprDomainLevel, ReprRule};
use conjure_cp::{domain_int, into_matrix, range};
use conjure_cp_rules::representation::{
    FunctionAsRelation, FunctionExplicit, FunctionPacked, MSetCounts, MSetOccurrence, MSetPacked,
    MSetRepetition, MatrixComponents, MatrixPacked, PartitionAsSet, PartitionOccurrence,
    PartitionPacked, PermutationAsFunction, RecordComponents, RecordPacked, RelationAsSet,
    RelationOccurrence, RelationPacked, SequenceExplicit, SequencePacked, SetExplicit,
    SetOccurrence, SetPacked, TupleComponents, TuplePacked, VariantComponents, VariantPacked,
};
use uniplate::Uniplate;

#[test]
fn representation_short_names_describe_the_generated_layout() {
    assert_eq!(MatrixComponents::SHORT_NAME, "components");
    assert_eq!(MatrixPacked::SHORT_NAME, "packed");
    assert_eq!(TupleComponents::SHORT_NAME, "components");
    assert_eq!(SetPacked::SHORT_NAME, "packed");
    assert_eq!(TuplePacked::SHORT_NAME, "packed");
    assert_eq!(SetExplicit::SHORT_NAME, "explicit");
    assert_eq!(SetOccurrence::SHORT_NAME, "occurrence");
    assert_eq!(RecordComponents::SHORT_NAME, "components");
    assert_eq!(RecordPacked::SHORT_NAME, "packed");
    assert_eq!(VariantComponents::SHORT_NAME, "components");
    assert_eq!(VariantPacked::SHORT_NAME, "packed");
    assert_eq!(SequenceExplicit::SHORT_NAME, "explicit");
    assert_eq!(SequencePacked::SHORT_NAME, "packed");
    assert_eq!(RelationAsSet::SHORT_NAME, "as_set");
    assert_eq!(FunctionAsRelation::SHORT_NAME, "as_relation");
    assert_eq!(FunctionExplicit::SHORT_NAME, "explicit");
    assert_eq!(MSetRepetition::SHORT_NAME, "repetition");
    assert_eq!(MSetCounts::SHORT_NAME, "counts");
    assert_eq!(MSetOccurrence::SHORT_NAME, "occurrence");
    assert_eq!(MSetPacked::SHORT_NAME, "packed");
}

#[test]
fn counts_equality_compares_canonical_slots_instead_of_enumerating_values() {
    let domain = |max_size| Domain::mset(MSetAttr::new_max_size(max_size), domain_int!(1..999));
    let mut symbols = SymbolTable::new();
    let mut lhs = symbols.gen_find(&domain(6));
    let mut rhs = symbols.gen_find(&domain(8));
    MSetCounts::init_for(&mut lhs).unwrap();
    MSetCounts::init_for(&mut rhs).unwrap();

    let equality = lhs
        .get_repr::<MSetCounts>()
        .unwrap()
        .equality_expr(&rhs.get_repr::<MSetCounts>().unwrap());
    let universe = equality.universe();

    // Six shared slots compare count and value; the two unmatched slots must have count zero.
    assert_eq!(
        universe
            .iter()
            .filter(|expr| matches!(expr, Expression::Eq(..)))
            .count(),
        14
    );
    assert!(
        universe
            .iter()
            .all(|expr| !matches!(expr, Expression::Sum(..) | Expression::Product(..)))
    );
}

#[test]
fn mset_union_domain_preserves_the_selected_reference_representation() {
    let domain = Domain::mset(MSetAttr::new_max_size(6), domain_int!(1..999));
    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    MSetCounts::init_for(&mut declaration).unwrap();

    let union = Expression::Union(
        Metadata::new(),
        Moo::new(Expression::from(Reference {
            ptr: declaration,
            repr: Some(MSetCounts::STORED),
        })),
        Moo::new(Expression::AbstractLiteral(
            Metadata::new(),
            AbstractLiteral::MSet(vec![1.into(), 2.into()]),
        )),
    );

    let result = union.domain_of().unwrap();
    let (attrs, _) = result.as_mset_ground().unwrap();
    assert_eq!(attrs.size, range!(2..8));
    assert_eq!(attrs.representation.as_deref(), Some("counts"));
}

#[test]
fn variant_components_and_packed_round_trip() {
    let domain = Domain::variant(vec![
        Field {
            name: Name::user("flag"),
            value: Domain::bool(),
        },
        Field {
            name: Name::user("value"),
            value: domain_int!(2..4),
        },
    ]);
    let value = Literal::AbstractLiteral(AbstractLiteral::Variant(Moo::new(Field {
        name: Name::user("value"),
        value: Literal::Int(3),
    })));

    let components = <VariantComponents as ReprRule>::DomainLevel::init(domain.clone()).unwrap();
    let component_assignment = components.down(value.clone()).unwrap();
    assert_eq!(component_assignment.tag, Literal::Int(2));
    assert_eq!(component_assignment.fields[0], Literal::Bool(false));
    assert_eq!(component_assignment.up(), value);

    let packed = <VariantPacked as ReprRule>::DomainLevel::init(domain.clone()).unwrap();
    let packed_assignment = packed.down(value.clone()).unwrap();
    assert_eq!(packed_assignment.packed, Literal::Int(3));
    assert_eq!(packed_assignment.up(), value);
    assert_eq!(VariantPacked::compactness_score(domain).unwrap(), 5);
}

#[test]
fn packed_matrix_round_trips_primitive_values_and_weird_indices() {
    let inner_indices = GroundDomain::Int(
        vec![
            conjure_cp::ast::Range::Single(1),
            conjure_cp::ast::Range::Single(3),
        ],
        None,
    );
    let domain = Domain::matrix(
        domain_int!(2..4),
        vec![Domain::bool(), Domain::from(inner_indices.clone()).into()],
    );
    let row = |values| {
        Literal::AbstractLiteral(AbstractLiteral::Matrix(
            values,
            Moo::new(inner_indices.clone()),
        ))
    };
    let value = Literal::AbstractLiteral(AbstractLiteral::Matrix(
        vec![
            row(vec![Literal::Int(2), Literal::Int(4)]),
            row(vec![Literal::Int(3), Literal::Int(2)]),
        ],
        Moo::new(GroundDomain::Bool),
    ));

    let state = <MatrixPacked as ReprRule>::DomainLevel::init(domain.clone()).unwrap();
    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.packed, Literal::Int(21));
    assert_eq!(assignment.up(), value);
    assert_eq!(MatrixPacked::compactness_score(domain.clone()).unwrap(), 81);

    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (new_symbols, constraints) = MatrixPacked::init_for(&mut declaration).unwrap();
    assert_eq!(new_symbols.iter_local().count(), 1);
    assert!(constraints.is_empty());
    let decoded = declaration
        .get_repr::<MatrixPacked>()
        .unwrap()
        .decoded_matrix();
    assert_eq!(
        decoded
            .universe()
            .iter()
            .filter(|expr| matches!(expr, Expression::SafeIndex(..)))
            .count(),
        4
    );
}

#[test]
fn packed_matrix_orders_booleans_false_before_true() {
    let domain = Domain::matrix(Domain::bool(), vec![domain_int!(1..2)]);
    let state = <MatrixPacked as ReprRule>::DomainLevel::init(domain).unwrap();
    assert_eq!(
        state.values.as_ref(),
        &[Literal::Bool(false), Literal::Bool(true)]
    );
    let value = Literal::AbstractLiteral(AbstractLiteral::Matrix(
        vec![Literal::Bool(true), Literal::Bool(false)],
        Moo::new(GroundDomain::Int(
            vec![conjure_cp::ast::Range::Bounded(1, 2)],
            None,
        )),
    ));
    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.packed, Literal::Int(2));
    assert_eq!(assignment.up(), value);
}

#[test]
fn matrix_representation_initialises_and_maps_indices() {
    let domain = Domain::matrix(
        Domain::bool(),
        vec![Domain::bool(), domain_int!(1, 3, 5, 7)],
    );

    let domain_state = <MatrixComponents as ReprRule>::DomainLevel::init(domain.clone()).unwrap();
    assert_eq!(domain_state.dimensions, vec![2, 4]);
    assert_eq!(domain_state.strides, vec![4, 1]);
    assert_eq!(
        domain_state
            .indices_lits_to_flat(&[Literal::Bool(true), Literal::Int(5)])
            .unwrap(),
        6
    );

    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (new_symbols, constraints) = MatrixComponents::init_for(&mut declaration).unwrap();
    assert!(constraints.is_empty());
    assert_eq!(new_symbols.iter_local().count(), 8);
    assert!(
        new_symbols
            .iter_local()
            .all(|(name, _)| name.to_string().contains("#components_"))
    );
    assert!(declaration.get_repr::<MatrixComponents>().is_some());

    let detached = declaration.detach();
    assert!(detached.get_repr::<MatrixComponents>().is_some());
}

#[test]
fn matrix_components_instantiate_uses_per_cell_element_domains() {
    let inner = Domain::sequence(sequence_attr(range!(0..10)), domain_int!(1..9));
    let domain = Domain::matrix(inner, vec![domain_int!(1..2)]);
    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    {
        let mut var = declaration.as_find_mut().expect("find");
        var.element_domains = Some(vec![
            Domain::sequence(sequence_attr(range!(3)), domain_int!(1..9)).into(),
            Domain::sequence(sequence_attr(range!(5)), domain_int!(1..9)).into(),
        ]);
    }

    MatrixComponents::init_for(&mut declaration).unwrap();
    let components = declaration
        .get_repr::<MatrixComponents>()
        .expect("MatrixComponents");
    let sizes: Vec<_> = components
        .elements
        .iter()
        .map(|elem| {
            let domain = elem.domain().unwrap();
            let GroundDomain::Sequence(attr, _) = domain.as_ground().unwrap() else {
                panic!("expected a sequence component domain, got {domain}");
            };
            attr.size.clone()
        })
        .collect();
    assert_eq!(sizes, vec![range!(3), range!(5)]);
}

#[test]
fn record_components_round_trip_values_in_canonical_field_order() {
    let domain = Domain::record(vec![
        Field {
            name: Name::user("z"),
            value: Domain::bool(),
        },
        Field {
            name: Name::user("a"),
            value: domain_int!(1..3),
        },
    ]);
    let state = <RecordComponents as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Record(vec![
        Field {
            name: Name::user("z"),
            value: Literal::Bool(true),
        },
        Field {
            name: Name::user("a"),
            value: Literal::Int(2),
        },
    ]));

    let assignment = state.down(value).unwrap();
    assert_eq!(
        assignment.up(),
        Literal::AbstractLiteral(AbstractLiteral::Record(vec![
            Field {
                name: Name::user("a"),
                value: Literal::Int(2),
            },
            Field {
                name: Name::user("z"),
                value: Literal::Bool(true),
            },
        ]))
    );
}

#[test]
fn packed_record_round_trips_boolean_integer_and_nested_record_fields() {
    let domain = Domain::record(vec![
        Field {
            name: Name::user("z"),
            value: Domain::record(vec![
                Field {
                    name: Name::user("flag"),
                    value: Domain::bool(),
                },
                Field {
                    name: Name::user("value"),
                    value: domain_int!(1, 3),
                },
            ]),
        },
        Field {
            name: Name::user("a"),
            value: Domain::bool(),
        },
    ]);
    let state = <RecordPacked as ReprRule>::DomainLevel::init(domain.clone()).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Record(vec![
        Field {
            name: Name::user("z"),
            value: Literal::AbstractLiteral(AbstractLiteral::Record(vec![
                Field {
                    name: Name::user("value"),
                    value: Literal::Int(3),
                },
                Field {
                    name: Name::user("flag"),
                    value: Literal::Bool(false),
                },
            ])),
        },
        Field {
            name: Name::user("a"),
            value: Literal::Bool(false),
        },
    ]));

    let assignment = state.down(value).unwrap();
    assert_eq!(assignment.packed, Literal::Int(1));
    assert_eq!(
        assignment.up(),
        Literal::AbstractLiteral(AbstractLiteral::Record(vec![
            Field {
                name: Name::user("a"),
                value: Literal::Bool(false),
            },
            Field {
                name: Name::user("z"),
                value: Literal::AbstractLiteral(AbstractLiteral::Record(vec![
                    Field {
                        name: Name::user("flag"),
                        value: Literal::Bool(false),
                    },
                    Field {
                        name: Name::user("value"),
                        value: Literal::Int(3),
                    },
                ])),
            },
        ]))
    );
    assert_eq!(RecordPacked::compactness_score(domain).unwrap(), 8);
}

#[test]
fn packed_tuple_round_trips_integer_values() {
    let domain = Domain::tuple(vec![domain_int!(2..4), domain_int!(10..12)]);
    let state = <TuplePacked as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Tuple(vec![
        Literal::Int(3),
        Literal::Int(11),
    ]));

    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.packed, Literal::Int(4));
    assert_eq!(assignment.up(), value);
}

#[test]
fn packed_tuple_round_trips_boolean_and_nested_values() {
    let domain = Domain::tuple(vec![
        Domain::bool(),
        Domain::tuple(vec![Domain::bool(), domain_int!(1..2)]),
    ]);
    let state = <TuplePacked as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Tuple(vec![
        Literal::Bool(false),
        Literal::AbstractLiteral(AbstractLiteral::Tuple(vec![
            Literal::Bool(true),
            Literal::Int(2),
        ])),
    ]));

    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.packed, Literal::Int(3));
    assert_eq!(assignment.up(), value);
    assert_eq!(
        state.values[0],
        vec![Literal::Bool(false), Literal::Bool(true)]
    );
}

#[test]
fn packed_tuple_uses_dense_holey_integer_digits() {
    let domain = Domain::tuple(vec![domain_int!(1, 3), domain_int!(5..6)]);
    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (_, constraints) = TuplePacked::init_for(&mut declaration).unwrap();

    assert!(constraints.is_empty());
    assert_eq!(TuplePacked::compactness_score(domain).unwrap(), 4);
}

#[test]
fn packed_tuple_supports_the_nullary_tuple() {
    let domain = Domain::tuple(vec![]);
    let state = <TuplePacked as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Tuple(vec![]));

    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.packed, Literal::Int(0));
    assert_eq!(assignment.up(), value);
}

#[test]
fn occurrence_set_round_trips_and_enforces_cardinality() {
    let domain = Domain::set(SetAttr::new_min_max_size(1, 2), domain_int!(1..3));
    let state = <SetOccurrence as ReprRule>::DomainLevel::init(domain.clone()).unwrap();
    let value =
        Literal::AbstractLiteral(AbstractLiteral::Set(vec![Literal::Int(3), Literal::Int(1)]));

    let assignment = state.down(value).unwrap();
    assert_eq!(
        assignment.up(),
        Literal::AbstractLiteral(AbstractLiteral::Set(
            vec![Literal::Int(1), Literal::Int(3),]
        ))
    );

    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (new_symbols, constraints) = SetOccurrence::init_for(&mut declaration).unwrap();
    assert_eq!(new_symbols.iter_local().count(), 3);
    assert_eq!(constraints.len(), 1);
}

#[test]
fn occurrence_set_supports_non_integer_elements() {
    let element_domain = Domain::tuple(vec![Domain::bool(), domain_int!(1..2)]);
    let domain = Domain::set(SetAttr::new_size(1), element_domain);
    let state = <SetOccurrence as ReprRule>::DomainLevel::init(domain).unwrap();
    let element = Literal::AbstractLiteral(AbstractLiteral::Tuple(vec![
        Literal::Bool(true),
        Literal::Int(2),
    ]));
    let value = Literal::AbstractLiteral(AbstractLiteral::Set(vec![element]));

    assert_eq!(state.down(value.clone()).unwrap().up(), value);
    assert!(
        state
            .occurs
            .iter()
            .all(|(key, _)| matches!(key, Literal::AbstractLiteral(AbstractLiteral::Tuple(_))))
    );
}

#[test]
fn explicit_set_round_trips_with_padding() {
    let domain = Domain::set(SetAttr::new_min_max_size(1, 3), domain_int!(1..4));
    let state = <SetExplicit as ReprRule>::DomainLevel::init(domain.clone()).unwrap();
    let value =
        Literal::AbstractLiteral(AbstractLiteral::Set(vec![Literal::Int(4), Literal::Int(2)]));

    let assignment = state.down(value).unwrap();
    assert_eq!(assignment.set_size, Some(Literal::Int(2)));
    assert_eq!(
        assignment.elems_matrix,
        Literal::from(conjure_cp::into_matrix!(vec![
            Literal::Int(2),
            Literal::Int(4),
            Literal::Int(1),
        ]))
    );
    assert_eq!(
        assignment.up(),
        Literal::AbstractLiteral(AbstractLiteral::Set(
            vec![Literal::Int(2), Literal::Int(4),]
        ))
    );

    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (new_symbols, constraints) = SetExplicit::init_for(&mut declaration).unwrap();
    assert_eq!(new_symbols.iter_local().count(), 2);
    assert_eq!(constraints.len(), 5);
    assert_eq!(
        constraints
            .iter()
            .flat_map(Uniplate::universe)
            .filter(|expr| matches!(expr, Expression::SafeIndex(..)))
            .count(),
        7
    );
}

#[test]
fn fixed_explicit_set_omits_the_cardinality_marker() {
    let domain = Domain::set(SetAttr::new_size(2), domain_int!(1..3));
    let state = <SetExplicit as ReprRule>::DomainLevel::init(domain.clone()).unwrap();
    let value =
        Literal::AbstractLiteral(AbstractLiteral::Set(vec![Literal::Int(3), Literal::Int(1)]));

    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.set_size, None);
    assert_eq!(
        assignment.up(),
        Literal::AbstractLiteral(AbstractLiteral::Set(
            vec![Literal::Int(1), Literal::Int(3),]
        ))
    );

    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (new_symbols, _) = SetExplicit::init_for(&mut declaration).unwrap();
    assert_eq!(new_symbols.iter_local().count(), 1);
    assert!(
        declaration
            .get_repr::<SetExplicit>()
            .unwrap()
            .set_size
            .is_none()
    );
}

#[test]
fn packed_set_round_trips_and_enforces_cardinality() {
    let domain = Domain::set(SetAttr::new_min_max_size(1, 2), domain_int!(1..3));
    let state = <SetPacked as ReprRule>::DomainLevel::init(domain.clone()).unwrap();
    let value =
        Literal::AbstractLiteral(AbstractLiteral::Set(vec![Literal::Int(3), Literal::Int(1)]));

    let assignment = state.down(value).unwrap();
    assert_eq!(assignment.packed, Literal::Int(5));
    assert_eq!(
        assignment.up(),
        Literal::AbstractLiteral(AbstractLiteral::Set(
            vec![Literal::Int(1), Literal::Int(3),]
        ))
    );

    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (new_symbols, constraints) = SetPacked::init_for(&mut declaration).unwrap();
    assert_eq!(new_symbols.iter_local().count(), 1);
    assert_eq!(constraints.len(), 1);

    let representation = declaration.get_repr::<SetPacked>().unwrap();
    let membership = representation.membership_expr(Expression::from(2));
    assert!(
        membership
            .universe()
            .iter()
            .any(|expr| matches!(expr, Expression::UnsafeMod(..)))
    );
    assert!(
        membership
            .universe()
            .iter()
            .all(|expr| !matches!(expr, Expression::MinionWInSet(..)))
    );

    assert_eq!(SetPacked::compactness_score(domain.clone()).unwrap(), 6);
    assert_eq!(SetOccurrence::compactness_score(domain).unwrap(), 8);
}

#[test]
fn packed_set_supports_non_integer_elements() {
    let domain = Domain::set(SetAttr::new_min_max_size(1, 2), Domain::bool());
    let state = <SetPacked as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Set(vec![Literal::Bool(true)]));

    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.packed, Literal::Int(2));
    assert_eq!(assignment.up(), value);
}

#[test]
fn repetition_mset_round_trips_and_omits_fixed_size_marker() {
    let domain = Domain::mset(MSetAttr::new(range!(3), range!(0..2)), domain_int!(1..2));
    let state = <MSetRepetition as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::MSet(vec![
        Literal::Int(2),
        Literal::Int(1),
        Literal::Int(2),
    ]));

    let assignment = state.down(value).unwrap();
    assert!(assignment.mset_size.is_none());
    assert_eq!(
        assignment.up(),
        Literal::AbstractLiteral(AbstractLiteral::MSet(vec![
            Literal::Int(1),
            Literal::Int(2),
            Literal::Int(2),
        ]))
    );
}

#[test]
fn counts_mset_round_trips_distinct_values_and_multiplicities() {
    let domain = Domain::mset(MSetAttr::new(range!(0..4), range!(0..3)), domain_int!(0..2));
    let state = <MSetCounts as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::MSet(vec![
        Literal::Int(1),
        Literal::Int(1),
        Literal::Int(2),
    ]));

    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(
        assignment.values_matrix,
        Literal::from(into_matrix!(vec![
            Literal::Int(1),
            Literal::Int(2),
            Literal::Int(0)
        ]))
    );
    assert_eq!(
        assignment.counts_matrix,
        Literal::from(into_matrix!(vec![
            Literal::Int(2),
            Literal::Int(1),
            Literal::Int(0)
        ]))
    );
    assert_eq!(assignment.up(), value);
}

#[test]
fn mset_min_occurrence_only_constrains_values_that_are_present() {
    let domain = Domain::mset(MSetAttr::new(range!(0..6), range!(2..3)), domain_int!(1..2));
    let valid = Literal::AbstractLiteral(AbstractLiteral::MSet(vec![
        Literal::Int(1),
        Literal::Int(1),
    ]));
    let invalid = Literal::AbstractLiteral(AbstractLiteral::MSet(vec![Literal::Int(1)]));

    let repetition = <MSetRepetition as ReprRule>::DomainLevel::init(domain.clone()).unwrap();
    let counts = <MSetCounts as ReprRule>::DomainLevel::init(domain.clone()).unwrap();
    let occurrence = <MSetOccurrence as ReprRule>::DomainLevel::init(domain.clone()).unwrap();
    let packed = <MSetPacked as ReprRule>::DomainLevel::init(domain).unwrap();

    assert_eq!(repetition.down(valid.clone()).unwrap().up(), valid);
    assert!(repetition.down(invalid.clone()).is_err());
    assert_eq!(counts.down(valid.clone()).unwrap().up(), valid);
    assert!(counts.down(invalid.clone()).is_err());
    assert_eq!(occurrence.down(valid.clone()).unwrap().up(), valid);
    assert!(occurrence.down(invalid.clone()).is_err());
    assert_eq!(packed.down(valid.clone()).unwrap().up(), valid);
    assert!(packed.down(invalid).is_err());
}

#[test]
fn occurrence_mset_supports_non_integer_elements() {
    let domain = Domain::mset(
        MSetAttr::new(range!(0..3), range!(0..2)),
        Domain::tuple(vec![Domain::bool(), domain_int!(1..2)]),
    );
    let state = <MSetOccurrence as ReprRule>::DomainLevel::init(domain).unwrap();
    let element = Literal::AbstractLiteral(AbstractLiteral::Tuple(vec![
        Literal::Bool(true),
        Literal::Int(2),
    ]));
    let value = Literal::AbstractLiteral(AbstractLiteral::MSet(vec![element.clone(), element]));

    assert_eq!(state.down(value.clone()).unwrap().up(), value);
    assert!(
        state
            .occurs
            .iter()
            .all(|(key, _)| matches!(key, Literal::AbstractLiteral(AbstractLiteral::Tuple(_))))
    );
}

#[test]
fn packed_mset_round_trips_mixed_radix_counts() {
    let domain = Domain::mset(MSetAttr::new(range!(1..4), range!(0..2)), Domain::bool());
    let state = <MSetPacked as ReprRule>::DomainLevel::init(domain.clone()).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::MSet(vec![
        Literal::Bool(false),
        Literal::Bool(true),
        Literal::Bool(true),
    ]));

    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.packed, Literal::Int(7));
    assert_eq!(assignment.up(), value);
    assert_eq!(MSetPacked::compactness_score(domain).unwrap(), 8);
}

fn sequence_attr(size: conjure_cp::ast::Range<i32>) -> SequenceAttr {
    SequenceAttr {
        size,
        jectivity: conjure_cp::ast::JectivityAttr::None,
        representation: None,
    }
}

#[test]
fn explicit_sequence_round_trips_fixed_length() {
    let domain = Domain::sequence(sequence_attr(range!(2)), domain_int!(1..3));
    let state = <SequenceExplicit as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Sequence(vec![
        Literal::Int(3),
        Literal::Int(1),
    ]));

    let assignment = state.down(value.clone()).unwrap();
    assert!(assignment.length.is_none());
    assert_eq!(assignment.up(), value);
}

#[test]
fn explicit_sequence_pads_variable_length_with_the_first_domain_value() {
    let domain = Domain::sequence(sequence_attr(range!(0..3)), domain_int!(1..3));
    let state = <SequenceExplicit as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Sequence(vec![Literal::Int(2)]));

    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.length, Some(Literal::Int(1)));
    let Literal::AbstractLiteral(AbstractLiteral::Matrix(elems, _)) = &assignment.values_matrix
    else {
        panic!("expected a matrix");
    };
    // Order is preserved; inactive positions are padded with the domain's first value (not
    // sorted, unlike a set's canonical symmetry-breaking padding).
    assert_eq!(
        elems,
        &vec![Literal::Int(2), Literal::Int(1), Literal::Int(1)]
    );
    assert_eq!(assignment.up(), value);
}

#[test]
fn packed_sequence_round_trips_and_preserves_order() {
    let domain = Domain::sequence(sequence_attr(range!(0..2)), domain_int!(1..3));
    let state = <SequencePacked as ReprRule>::DomainLevel::init(domain.clone()).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Sequence(vec![
        Literal::Int(3),
        Literal::Int(1),
    ]));

    let assignment = state.down(value.clone()).unwrap();
    let packed = assignment.packed.clone();
    assert_eq!(assignment.up(), value);

    // A different order must encode to a different packed value.
    let reversed = Literal::AbstractLiteral(AbstractLiteral::Sequence(vec![
        Literal::Int(1),
        Literal::Int(3),
    ]));
    let reversed_assignment = state.down(reversed.clone()).unwrap();
    assert_ne!(packed, reversed_assignment.packed);
    assert_eq!(reversed_assignment.up(), reversed);

    // length digit (0..=2, radix 3) * two value digits (int(1..3), radix 3 each)
    assert_eq!(
        SequencePacked::compactness_score(domain).unwrap(),
        3 * 3 * 3
    );
}

#[test]
fn packed_sequence_supports_a_fixed_length_with_no_length_digit() {
    let domain = Domain::sequence(sequence_attr(range!(2)), Domain::bool());
    let state = <SequencePacked as ReprRule>::DomainLevel::init(domain.clone()).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Sequence(vec![
        Literal::Bool(false),
        Literal::Bool(true),
    ]));

    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.up(), value);
    assert_eq!(SequencePacked::compactness_score(domain).unwrap(), 4);
}

#[test]
fn explicit_sequence_rejects_unbounded_size() {
    let domain = Domain::sequence(
        sequence_attr(conjure_cp::ast::Range::Unbounded),
        domain_int!(1..3),
    );
    assert!(<SequenceExplicit as ReprRule>::DomainLevel::init(domain).is_err());
}

#[test]
fn relation_as_set_round_trips_binary_pairs() {
    let domain = Domain::relation(
        RelAttr {
            representation: None,
            size: range!(2),
            binary: vec![],
        },
        vec![domain_int!(1..3), domain_int!(4..6)],
    );
    let state = <RelationAsSet as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Relation(vec![
        vec![Literal::Int(1), Literal::Int(4)],
        vec![Literal::Int(2), Literal::Int(5)],
    ]));

    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.up(), value);
}

#[test]
fn relation_as_set_round_trips_ternary_relations() {
    // Arity is no longer restricted to binary; only binary *attributes* (reflexive/symmetric/
    // etc) require exactly two columns, checked separately below.
    let domain = Domain::relation(
        RelAttr {
            representation: None,
            size: range!(1),
            binary: vec![],
        },
        vec![domain_int!(1..3), domain_int!(1..3), domain_int!(1..3)],
    );
    let state = <RelationAsSet as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Relation(vec![vec![
        Literal::Int(1),
        Literal::Int(2),
        Literal::Int(3),
    ]]));

    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.up(), value);
}

#[test]
fn relation_as_set_rejects_binary_attributes_on_a_ternary_relation() {
    let domain = Domain::relation(
        RelAttr {
            representation: None,
            size: range!(1),
            binary: vec![BinaryAttr::Reflexive],
        },
        vec![domain_int!(1..3), domain_int!(1..3), domain_int!(1..3)],
    );
    assert!(<RelationAsSet as ReprRule>::DomainLevel::init(domain).is_err());
}

#[test]
fn relation_as_set_rejects_binary_attributes_when_columns_differ() {
    let domain = Domain::relation(
        RelAttr {
            representation: None,
            size: range!(1),
            binary: vec![BinaryAttr::Reflexive],
        },
        vec![domain_int!(1..3), domain_int!(4..6)],
    );
    assert!(<RelationAsSet as ReprRule>::DomainLevel::init(domain).is_err());
}

#[test]
fn relation_as_set_reflexive_builds_one_structural_constraint() {
    let domain = Domain::relation(
        RelAttr {
            representation: None,
            size: range!(3),
            binary: vec![BinaryAttr::Reflexive],
        },
        vec![domain_int!(1..3), domain_int!(1..3)],
    );
    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (_, constraints) = RelationAsSet::init_for(&mut declaration).unwrap();
    assert_eq!(constraints.len(), 1);
}

fn binary_attr_constraint_count(binary: Vec<BinaryAttr>) -> usize {
    let domain = Domain::relation(
        RelAttr {
            representation: None,
            size: range!(3),
            binary,
        },
        vec![domain_int!(1..3), domain_int!(1..3)],
    );
    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (_, constraints) = RelationAsSet::init_for(&mut declaration).unwrap();
    constraints.len()
}

#[test]
fn relation_left_total_and_right_total_each_build_one_structural_constraint() {
    assert_eq!(binary_attr_constraint_count(vec![BinaryAttr::LeftTotal]), 1);
    assert_eq!(
        binary_attr_constraint_count(vec![BinaryAttr::RightTotal]),
        1
    );
}

#[test]
fn relation_derived_binary_attrs_expand_to_their_base_formula_count() {
    // LinearOrder = Total + AntiSymmetric + Transitive
    assert_eq!(
        binary_attr_constraint_count(vec![BinaryAttr::LinearOrder]),
        3
    );
    // WeakOrder = Total + Transitive
    assert_eq!(binary_attr_constraint_count(vec![BinaryAttr::WeakOrder]), 2);
    // PreOrder = Reflexive + Transitive
    assert_eq!(binary_attr_constraint_count(vec![BinaryAttr::PreOrder]), 2);
    // StrictPartialOrder = Irreflexive + ASymmetric + Transitive
    assert_eq!(
        binary_attr_constraint_count(vec![BinaryAttr::StrictPartialOrder]),
        3
    );
}

#[test]
fn relation_occurrence_round_trips_binary_pairs() {
    let domain = Domain::relation(
        RelAttr {
            representation: None,
            size: range!(2),
            binary: vec![],
        },
        vec![domain_int!(1..3), domain_int!(1..2)],
    );
    let state = <RelationOccurrence as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Relation(vec![
        vec![Literal::Int(1), Literal::Int(1)],
        vec![Literal::Int(2), Literal::Int(2)],
    ]));

    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.up(), value);
}

#[test]
fn relation_occurrence_round_trips_ternary_relations() {
    let domain = Domain::relation(
        RelAttr {
            representation: None,
            size: range!(1),
            binary: vec![],
        },
        vec![domain_int!(1..2), domain_int!(1..2), Domain::bool()],
    );
    let state = <RelationOccurrence as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Relation(vec![vec![
        Literal::Int(2),
        Literal::Int(1),
        Literal::Bool(true),
    ]]));

    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.up(), value);
}

#[test]
fn relation_occurrence_rejects_a_compound_column() {
    // A set-typed column can't index a matrix; only `RelationAsSet` supports it.
    let domain = Domain::relation(
        RelAttr {
            representation: None,
            size: range!(1),
            binary: vec![],
        },
        vec![
            domain_int!(1..2),
            Domain::set(SetAttr::new(range!(2)), domain_int!(1..3)),
        ],
    );
    assert!(<RelationOccurrence as ReprRule>::DomainLevel::init(domain).is_err());
}

#[test]
fn relation_occurrence_reflexive_and_symmetric_build_two_structural_constraints_plus_cardinality() {
    let domain = Domain::relation(
        RelAttr {
            representation: None,
            size: conjure_cp::ast::Range::<i32>::Unbounded,
            binary: vec![BinaryAttr::Reflexive, BinaryAttr::Symmetric],
        },
        vec![domain_int!(1..3), domain_int!(1..3)],
    );
    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (_, constraints) = RelationOccurrence::init_for(&mut declaration).unwrap();
    // One cardinality range constraint (size is unbounded, so min != max) plus one formula per
    // binary attribute.
    assert_eq!(constraints.len(), 3);
}

#[test]
fn relation_occurrence_fixed_size_builds_an_equality_cardinality_constraint() {
    let domain = Domain::relation(
        RelAttr {
            representation: None,
            size: range!(2),
            binary: vec![],
        },
        vec![domain_int!(1..3), domain_int!(1..2)],
    );
    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (_, constraints) = RelationOccurrence::init_for(&mut declaration).unwrap();
    assert_eq!(constraints.len(), 1);
}

#[test]
fn relation_packed_round_trips_binary_pairs() {
    let domain = Domain::relation(
        RelAttr {
            representation: None,
            size: range!(2),
            binary: vec![],
        },
        vec![domain_int!(1..3), domain_int!(1..2)],
    );
    let state = <RelationPacked as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Relation(vec![
        vec![Literal::Int(1), Literal::Int(1)],
        vec![Literal::Int(2), Literal::Int(2)],
    ]));

    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.up(), value);
}

#[test]
fn relation_packed_round_trips_a_set_typed_column() {
    // More general than RelationOccurrence: any enumerable column works, not just
    // matrix-indexable ones, as long as the combined cartesian product stays small.
    let domain = Domain::relation(
        RelAttr {
            representation: None,
            size: range!(2),
            binary: vec![],
        },
        vec![
            domain_int!(1..2),
            Domain::set(SetAttr::new(range!(2)), domain_int!(1..3)),
        ],
    );
    let state = <RelationPacked as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Relation(vec![
        vec![
            Literal::Int(1),
            Literal::AbstractLiteral(AbstractLiteral::Set(vec![Literal::Int(1), Literal::Int(2)])),
        ],
        vec![
            Literal::Int(1),
            Literal::AbstractLiteral(AbstractLiteral::Set(vec![Literal::Int(1), Literal::Int(3)])),
        ],
    ]));

    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.up(), value);
}

#[test]
fn relation_packed_rejects_a_too_large_cartesian_product() {
    // 6 columns of int(1..3) is 3^6 = 729 possible tuples, far over the 30-bit cap.
    let domain = Domain::relation(
        RelAttr {
            representation: None,
            size: range!(2),
            binary: vec![],
        },
        vec![domain_int!(1..3); 6],
    );
    assert!(<RelationPacked as ReprRule>::DomainLevel::init(domain).is_err());
}

#[test]
fn relation_packed_reflexive_builds_a_cardinality_and_a_structural_constraint() {
    // Unlike RelationAsSet (which delegates cardinality entirely to set_decl's own eventual
    // representation), RelationPacked always emits its own cardinality constraint directly, so a
    // fixed size plus one binary attribute gives two constraints, not one.
    let domain = Domain::relation(
        RelAttr {
            representation: None,
            size: range!(3),
            binary: vec![BinaryAttr::Reflexive],
        },
        vec![domain_int!(1..3), domain_int!(1..3)],
    );
    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (_, constraints) = RelationPacked::init_for(&mut declaration).unwrap();
    assert_eq!(constraints.len(), 2);
}

#[test]
fn relation_packed_is_more_compact_than_occurrence_for_a_bounded_size() {
    // Both represent every possible relation value, so for an *unbounded* size their compactness
    // is mathematically identical (sum_k C(n,k) == 2^n); packed only wins once the size is
    // bounded narrowly enough for the binomial sum to undercut 2^n.
    let domain = Domain::relation(
        RelAttr {
            representation: None,
            size: range!(2),
            binary: vec![],
        },
        vec![domain_int!(1..3), domain_int!(1..3)],
    );
    assert!(
        RelationPacked::compactness_score(domain.clone()).unwrap()
            < RelationOccurrence::compactness_score(domain).unwrap()
    );
}

fn func_attr(
    size: conjure_cp::ast::Range<i32>,
    partiality: PartialityAttr,
    jectivity: JectivityAttr,
) -> FuncAttr {
    FuncAttr {
        representation: None,
        size,
        partiality,
        jectivity,
    }
}

#[test]
fn function_as_relation_round_trips_pairs() {
    let domain = Domain::function(
        func_attr(range!(0..2), PartialityAttr::Partial, JectivityAttr::None),
        domain_int!(1..5),
        Domain::bool(),
    );
    let state = <FunctionAsRelation as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Function(vec![
        (Literal::Int(2), Literal::Bool(true)),
        (Literal::Int(4), Literal::Bool(false)),
    ]));

    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.up(), value);
}

#[test]
fn function_as_relation_total_function_builds_only_the_well_formedness_constraint() {
    let domain = Domain::function(
        func_attr(
            conjure_cp::ast::Range::Unbounded,
            PartialityAttr::Total,
            JectivityAttr::None,
        ),
        domain_int!(1..3),
        Domain::bool(),
    );
    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (_, constraints) = FunctionAsRelation::init_for(&mut declaration).unwrap();
    // Well-formedness, and nothing else: totality follows from it together with the relation's
    // fixed size, and `image` reads the relation directly rather than a forward lookup table.
    assert_eq!(constraints.len(), 1);
}

/// A bijection covers the codomain without introducing inverse witnesses.
#[test]
fn function_as_relation_bijective_adds_injective_and_surjective_constraints() {
    let domain = Domain::function(
        func_attr(range!(3), PartialityAttr::Total, JectivityAttr::Bijective),
        domain_int!(1..3),
        domain_int!(1..3),
    );
    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (_, constraints) = FunctionAsRelation::init_for(&mut declaration).unwrap();
    // Functionality and injectivity compare pairs. Each image must occur in the graph.
    let (pairwise, coverage) = constraints.split_at(2);
    assert!(pairwise.iter().all(|c| matches!(c, Expression::And(..))));
    assert_eq!(coverage.len(), 3);
    assert!(coverage.iter().all(|c| matches!(c, Expression::Or(..))));
}

#[test]
fn explicit_function_round_trips_total_function() {
    let domain = Domain::function(
        func_attr(range!(3), PartialityAttr::Total, JectivityAttr::None),
        domain_int!(1..3),
        Domain::bool(),
    );
    let state = <FunctionExplicit as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Function(vec![
        (Literal::Int(1), Literal::Bool(true)),
        (Literal::Int(2), Literal::Bool(false)),
        (Literal::Int(3), Literal::Bool(true)),
    ]));

    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.up(), value);
}

#[test]
fn explicit_function_round_trips_partial_function_and_pads_undefined_positions() {
    let domain = Domain::function(
        func_attr(range!(0..2), PartialityAttr::Partial, JectivityAttr::None),
        domain_int!(1..3),
        domain_int!(10..12),
    );
    let state = <FunctionExplicit as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Function(vec![(
        Literal::Int(2),
        Literal::Int(11),
    )]));

    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.up(), value);
}

#[test]
fn explicit_function_total_bijective_builds_alldiff_and_surjective_constraints() {
    let domain = Domain::function(
        func_attr(range!(3), PartialityAttr::Total, JectivityAttr::Bijective),
        domain_int!(1..3),
        domain_int!(1..3),
    );
    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (_, constraints) = FunctionExplicit::init_for(&mut declaration).unwrap();
    // one allDiff (injective, total) + one surjective "or" per codomain value.
    assert_eq!(constraints.len(), 1 + 3);
}

#[test]
fn explicit_function_partial_injective_builds_guarded_pairwise_constraints() {
    let domain = Domain::function(
        func_attr(
            range!(0..3),
            PartialityAttr::Partial,
            JectivityAttr::Injective,
        ),
        domain_int!(1..3),
        domain_int!(1..3),
    );
    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (_, constraints) = FunctionExplicit::init_for(&mut declaration).unwrap();
    // one cardinality bound (maxSize 3 is not Unbounded) + one canonical-padding constraint per
    // domain position + guarded pairwise over 3 domain positions: C(3,2) = 3 constraints.
    assert_eq!(constraints.len(), 1 + 3 + 3);
}

#[test]
fn compactness_prefers_function_as_relation_for_a_sparse_partial_function() {
    // A large domain (100 values) with at most 2 entries: the relation only needs to size
    // itself for those 2 entries, while the explicit matrix needs one atom per domain value.
    let domain = Domain::function(
        func_attr(range!(0..2), PartialityAttr::Partial, JectivityAttr::None),
        domain_int!(1..100),
        Domain::bool(),
    );
    assert!(
        FunctionAsRelation::compactness_score(domain.clone()).unwrap()
            < FunctionExplicit::compactness_score(domain).unwrap()
    );
}

#[test]
fn compactness_prefers_function_explicit_for_a_total_function() {
    // A small total function: both score similarly (entries == domain size), but explicit
    // avoids the relation's extra tuple-key overhead, so it should not score worse.
    let domain = Domain::function(
        func_attr(range!(3), PartialityAttr::Total, JectivityAttr::None),
        domain_int!(1..3),
        Domain::bool(),
    );
    assert!(
        FunctionExplicit::compactness_score(domain.clone()).unwrap()
            <= FunctionAsRelation::compactness_score(domain).unwrap()
    );
}

fn partition_attr(
    num_parts: conjure_cp::ast::Range<i32>,
    part_len: conjure_cp::ast::Range<i32>,
    is_regular: bool,
) -> PartitionAttr {
    PartitionAttr {
        representation: None,
        num_parts,
        part_len,
        is_regular,
    }
}

#[test]
fn partition_as_set_round_trips_values() {
    let domain = Domain::partition(
        partition_attr(range!(2), range!(3), true),
        domain_int!(1..6),
    );
    let state = <PartitionAsSet as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Partition(vec![
        vec![Literal::Int(1), Literal::Int(2), Literal::Int(3)],
        vec![Literal::Int(4), Literal::Int(5), Literal::Int(6)],
    ]));

    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.up(), value);
}

#[test]
fn partition_as_set_round_trips_a_set_typed_inner_domain() {
    let inner = Domain::set(SetAttr::new(range!(1)), domain_int!(1..3));
    let domain = Domain::partition(partition_attr(range!(1), range!(2), false), inner);
    let state = <PartitionAsSet as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Partition(vec![vec![
        Literal::AbstractLiteral(AbstractLiteral::Set(vec![Literal::Int(1)])),
        Literal::AbstractLiteral(AbstractLiteral::Set(vec![Literal::Int(2)])),
    ]]));

    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.up(), value);
}

#[test]
fn partition_as_set_rejects_a_non_partition_domain() {
    let domain = domain_int!(1..3);
    assert!(<PartitionAsSet as ReprRule>::DomainLevel::init(domain).is_err());
}

#[test]
fn partition_as_set_non_regular_builds_exactly_once_and_non_empty_constraints() {
    let domain = Domain::partition(
        partition_attr(range!(2), conjure_cp::ast::Range::Unbounded, false),
        domain_int!(1..6),
    );
    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (_, constraints) = PartitionAsSet::init_for(&mut declaration).unwrap();
    assert_eq!(constraints.len(), 2);
}

#[test]
fn partition_as_set_regular_infers_a_fixed_part_size_from_a_fixed_num_parts() {
    let domain = Domain::partition(
        partition_attr(range!(2), conjure_cp::ast::Range::Unbounded, true),
        domain_int!(1..6),
    );
    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (_, constraints) = PartitionAsSet::init_for(&mut declaration).unwrap();
    assert_eq!(constraints.len(), 2);
}

#[test]
fn partition_as_set_regular_infers_a_fixed_num_parts_from_a_fixed_part_size() {
    let domain = Domain::partition(
        partition_attr(conjure_cp::ast::Range::Unbounded, range!(3), true),
        domain_int!(1..6),
    );
    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (_, constraints) = PartitionAsSet::init_for(&mut declaration).unwrap();
    assert_eq!(constraints.len(), 2);
}

#[test]
fn partition_as_set_regular_adds_a_third_constraint_when_part_size_is_not_fixed() {
    // Neither `numParts` nor `partSize` is pinned to a single value here, so the regular ->
    // fixed-size inference (`numParts` or `partSize` singleton + `regular` forces the other)
    // cannot kick in, and the pairwise "all parts equal size" constraint is genuinely needed.
    let domain = Domain::partition(
        partition_attr(
            conjure_cp::ast::Range::Unbounded,
            conjure_cp::ast::Range::Unbounded,
            true,
        ),
        domain_int!(1..6),
    );
    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (_, constraints) = PartitionAsSet::init_for(&mut declaration).unwrap();
    assert_eq!(constraints.len(), 3);
}

#[test]
fn partition_as_set_regular_is_redundant_when_part_size_is_already_fixed() {
    // `regular` is automatically implied once `partSize` fixes an exact size, so stating it
    // again should not add a third structural constraint (mirrors Conjure's own `fixedPartSize`
    // guard in `PartitionAsSet.hs`).
    let domain = Domain::partition(
        partition_attr(range!(2), range!(3), true),
        domain_int!(1..6),
    );
    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (_, constraints) = PartitionAsSet::init_for(&mut declaration).unwrap();
    assert_eq!(constraints.len(), 2);
}

#[test]
fn partition_occurrence_round_trips_values() {
    let domain = Domain::partition(
        partition_attr(range!(2), range!(3), true),
        domain_int!(1..6),
    );
    let state = <PartitionOccurrence as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Partition(vec![
        vec![Literal::Int(1), Literal::Int(2), Literal::Int(3)],
        vec![Literal::Int(4), Literal::Int(5), Literal::Int(6)],
    ]));

    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.up(), value);
}

#[test]
fn partition_occurrence_canonicalises_part_order() {
    // Parts are relabelled in first-occurrence (domain scan) order, regardless of the order the
    // literal itself lists them in -- this must agree with `symmetry_breaking_expr`'s own
    // ordering, or a valid literal could fail the very constraint meant to allow it.
    let domain = Domain::partition(
        partition_attr(range!(2), range!(3), false),
        domain_int!(1..6),
    );
    let state = <PartitionOccurrence as ReprRule>::DomainLevel::init(domain).unwrap();
    let given = Literal::AbstractLiteral(AbstractLiteral::Partition(vec![
        vec![Literal::Int(4), Literal::Int(5), Literal::Int(6)],
        vec![Literal::Int(1), Literal::Int(2), Literal::Int(3)],
    ]));
    let canonical = Literal::AbstractLiteral(AbstractLiteral::Partition(vec![
        vec![Literal::Int(1), Literal::Int(2), Literal::Int(3)],
        vec![Literal::Int(4), Literal::Int(5), Literal::Int(6)],
    ]));

    let assignment = state.down(given).unwrap();
    assert_eq!(assignment.up(), canonical);
}

#[test]
fn partition_occurrence_round_trips_uneven_part_sizes() {
    let domain = Domain::partition(
        partition_attr(
            conjure_cp::ast::Range::Unbounded,
            conjure_cp::ast::Range::Unbounded,
            false,
        ),
        domain_int!(1..5),
    );
    let state = <PartitionOccurrence as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Partition(vec![
        vec![Literal::Int(1)],
        vec![Literal::Int(2), Literal::Int(3), Literal::Int(4)],
        vec![Literal::Int(5)],
    ]));

    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.up(), value);
}

#[test]
fn partition_occurrence_rejects_a_non_partition_domain() {
    let domain = domain_int!(1..3);
    assert!(<PartitionOccurrence as ReprRule>::DomainLevel::init(domain).is_err());
}

#[test]
fn partition_occurrence_rejects_a_non_int_inner_domain() {
    let inner = Domain::set(SetAttr::new(range!(1)), domain_int!(1..3));
    let domain = Domain::partition(partition_attr(range!(1), range!(2), false), inner);
    assert!(<PartitionOccurrence as ReprRule>::DomainLevel::init(domain).is_err());
}

#[test]
fn partition_occurrence_non_regular_builds_five_structural_constraints() {
    let domain = Domain::partition(
        partition_attr(range!(2), conjure_cp::ast::Range::Unbounded, false),
        domain_int!(1..6),
    );
    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (_, constraints) = PartitionOccurrence::init_for(&mut declaration).unwrap();
    assert_eq!(constraints.len(), 5);
}

#[test]
fn partition_occurrence_regular_adds_a_sixth_constraint_when_part_size_is_not_fixed() {
    let domain = Domain::partition(
        partition_attr(
            conjure_cp::ast::Range::Unbounded,
            conjure_cp::ast::Range::Unbounded,
            true,
        ),
        domain_int!(1..6),
    );
    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (_, constraints) = PartitionOccurrence::init_for(&mut declaration).unwrap();
    assert_eq!(constraints.len(), 6);
}

#[test]
fn partition_occurrence_regular_infers_a_fixed_part_size_from_a_fixed_num_parts() {
    let domain = Domain::partition(
        partition_attr(range!(2), conjure_cp::ast::Range::Unbounded, true),
        domain_int!(1..6),
    );
    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (_, constraints) = PartitionOccurrence::init_for(&mut declaration).unwrap();
    assert_eq!(constraints.len(), 5);
}

#[test]
fn partition_packed_round_trips_values() {
    let domain = Domain::partition(
        partition_attr(range!(2), range!(3), true),
        domain_int!(1..6),
    );
    let state = <PartitionPacked as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Partition(vec![
        vec![Literal::Int(1), Literal::Int(2), Literal::Int(3)],
        vec![Literal::Int(4), Literal::Int(5), Literal::Int(6)],
    ]));

    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.up(), value);
}

#[test]
fn partition_packed_canonicalises_part_order() {
    let domain = Domain::partition(
        partition_attr(range!(2), range!(3), false),
        domain_int!(1..6),
    );
    let state = <PartitionPacked as ReprRule>::DomainLevel::init(domain).unwrap();
    let given = Literal::AbstractLiteral(AbstractLiteral::Partition(vec![
        vec![Literal::Int(4), Literal::Int(5), Literal::Int(6)],
        vec![Literal::Int(1), Literal::Int(2), Literal::Int(3)],
    ]));
    let canonical = Literal::AbstractLiteral(AbstractLiteral::Partition(vec![
        vec![Literal::Int(1), Literal::Int(2), Literal::Int(3)],
        vec![Literal::Int(4), Literal::Int(5), Literal::Int(6)],
    ]));

    let assignment = state.down(given).unwrap();
    assert_eq!(assignment.up(), canonical);
}

#[test]
fn partition_packed_round_trips_uneven_part_sizes() {
    let domain = Domain::partition(
        partition_attr(
            conjure_cp::ast::Range::Unbounded,
            conjure_cp::ast::Range::Unbounded,
            false,
        ),
        domain_int!(1..5),
    );
    let state = <PartitionPacked as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Partition(vec![
        vec![Literal::Int(1)],
        vec![Literal::Int(2), Literal::Int(3), Literal::Int(4)],
        vec![Literal::Int(5)],
    ]));

    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.up(), value);
}

#[test]
fn partition_packed_round_trips_a_set_typed_inner_domain() {
    // Unlike PartitionOccurrence, packing only needs an enumerable inner domain, not a
    // matrix-indexable one. The inner domain has exactly 2 values ({1} and {2}), so a single
    // size-2 part covers it completely.
    let inner = Domain::set(SetAttr::new(range!(1)), domain_int!(1..2));
    let domain = Domain::partition(partition_attr(range!(1), range!(2), false), inner);
    let state = <PartitionPacked as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Partition(vec![vec![
        Literal::AbstractLiteral(AbstractLiteral::Set(vec![Literal::Int(1)])),
        Literal::AbstractLiteral(AbstractLiteral::Set(vec![Literal::Int(2)])),
    ]]));

    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.up(), value);
}

#[test]
fn partition_packed_rejects_a_non_partition_domain() {
    let domain = domain_int!(1..3);
    assert!(<PartitionPacked as ReprRule>::DomainLevel::init(domain).is_err());
}

#[test]
fn partition_packed_non_regular_builds_five_structural_constraints() {
    let domain = Domain::partition(
        partition_attr(range!(2), conjure_cp::ast::Range::Unbounded, false),
        domain_int!(1..6),
    );
    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (_, constraints) = PartitionPacked::init_for(&mut declaration).unwrap();
    assert_eq!(constraints.len(), 5);
}

#[test]
fn partition_packed_regular_adds_a_sixth_constraint_when_part_size_is_not_fixed() {
    let domain = Domain::partition(
        partition_attr(
            conjure_cp::ast::Range::Unbounded,
            conjure_cp::ast::Range::Unbounded,
            true,
        ),
        domain_int!(1..6),
    );
    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (_, constraints) = PartitionPacked::init_for(&mut declaration).unwrap();
    assert_eq!(constraints.len(), 6);
}

#[test]
fn partition_packed_regular_infers_a_fixed_part_size_from_a_fixed_num_parts() {
    let domain = Domain::partition(
        partition_attr(range!(2), conjure_cp::ast::Range::Unbounded, true),
        domain_int!(1..6),
    );
    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (_, constraints) = PartitionPacked::init_for(&mut declaration).unwrap();
    assert_eq!(constraints.len(), 5);
}

#[test]
fn partition_packed_is_more_compact_than_occurrence_for_a_bounded_size() {
    // Both use the same maxNumParts, but PartitionOccurrence's WhichPart lives in its own
    // n-cell matrix domain (compactness counts each cell), while PartitionPacked folds the same
    // n digits into one int -- so packed's domain-size compactness score should never exceed
    // occurrence's for the same partition domain.
    let domain = Domain::partition(
        partition_attr(range!(2), conjure_cp::ast::Range::Unbounded, false),
        domain_int!(1..6),
    );
    assert!(
        PartitionPacked::compactness_score(domain.clone()).unwrap()
            <= PartitionOccurrence::compactness_score(domain).unwrap()
    );
}

fn permutation_attr(num_moved: conjure_cp::ast::Range<i32>) -> PermutationAttr {
    PermutationAttr {
        representation: None,
        num_moved,
    }
}

#[test]
fn permutation_as_function_round_trips_a_single_cycle() {
    let domain = Domain::permutation(
        permutation_attr(conjure_cp::ast::Range::Unbounded),
        domain_int!(1..5),
    );
    let state = <PermutationAsFunction as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Permutation(vec![vec![
        Literal::Int(1),
        Literal::Int(3),
        Literal::Int(5),
    ]]));

    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.up(), value);
}

#[test]
fn permutation_as_function_round_trips_multiple_disjoint_cycles() {
    let domain = Domain::permutation(
        permutation_attr(conjure_cp::ast::Range::Unbounded),
        domain_int!(1..6),
    );
    let state = <PermutationAsFunction as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Permutation(vec![
        vec![Literal::Int(1), Literal::Int(2)],
        vec![Literal::Int(3), Literal::Int(4), Literal::Int(5)],
    ]));

    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.up(), value);
}

#[test]
fn permutation_as_function_round_trips_the_identity() {
    // Every element is an (implicit) fixed point: the literal has no cycles at all.
    let domain = Domain::permutation(
        permutation_attr(conjure_cp::ast::Range::Unbounded),
        domain_int!(1..4),
    );
    let state = <PermutationAsFunction as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Permutation(vec![]));

    let assignment = state.down(value.clone()).unwrap();
    assert_eq!(assignment.up(), value);
}

#[test]
fn permutation_as_function_rejects_a_cycle_element_outside_its_domain() {
    let domain = Domain::permutation(
        permutation_attr(conjure_cp::ast::Range::Unbounded),
        domain_int!(1..3),
    );
    let state = <PermutationAsFunction as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Permutation(vec![vec![
        Literal::Int(1),
        Literal::Int(99),
    ]]));

    assert!(state.down(value).is_err());
}

#[test]
fn permutation_as_function_rejects_an_element_appearing_in_two_cycles() {
    let domain = Domain::permutation(
        permutation_attr(conjure_cp::ast::Range::Unbounded),
        domain_int!(1..4),
    );
    let state = <PermutationAsFunction as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Permutation(vec![
        vec![Literal::Int(1), Literal::Int(2)],
        vec![Literal::Int(2), Literal::Int(3)],
    ]));

    assert!(state.down(value).is_err());
}

#[test]
fn permutation_as_function_rejects_a_non_permutation_domain() {
    let domain = domain_int!(1..3);
    assert!(<PermutationAsFunction as ReprRule>::DomainLevel::init(domain).is_err());
}

#[test]
fn permutation_as_function_builds_three_structural_constraints() {
    // numMoved's range check, plus the two round-trip constraints (backwards . forwards = id and
    // forwards . backwards = id). Nested constraints from whatever representation gets chosen for
    // the forwards/backwards Function-typed aux declarations themselves are added by a later pass
    // over those new declarations, not eagerly folded into this count.
    let domain = Domain::permutation(
        permutation_attr(conjure_cp::ast::Range::Unbounded),
        domain_int!(1..4),
    );
    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (_, constraints) = PermutationAsFunction::init_for(&mut declaration).unwrap();
    assert_eq!(constraints.len(), 3);
}

#[test]
fn packed_function_round_trips_a_total_function() {
    let domain = Domain::function(
        func_attr(range!(3), PartialityAttr::Total, JectivityAttr::None),
        domain_int!(1..3),
        domain_int!(7..8),
    );
    let state = <FunctionPacked as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Function(vec![
        (Literal::Int(1), Literal::Int(8)),
        (Literal::Int(2), Literal::Int(7)),
        (Literal::Int(3), Literal::Int(8)),
    ]));
    let down = state.down(value.clone()).unwrap();
    assert!(matches!(down.packed, Literal::Int(_)));
    assert_eq!(down.up(), value);
}

/// A partial function's digits carry definedness themselves: digit 0 means "defines nothing here",
/// so the domain has exactly `(codomain + 1) ** |domain|` values and an undefined key round-trips
/// by being absent rather than by holding some padding value.
#[test]
fn packed_function_round_trips_a_partial_function() {
    let domain = Domain::function(
        func_attr(
            conjure_cp::ast::Range::Unbounded,
            PartialityAttr::Partial,
            JectivityAttr::None,
        ),
        domain_int!(1..3),
        domain_int!(7..8),
    );
    let state = <FunctionPacked as ReprRule>::DomainLevel::init(domain.clone()).unwrap();
    assert_eq!(FunctionPacked::compactness_score(domain).unwrap(), 27);

    let value = Literal::AbstractLiteral(AbstractLiteral::Function(vec![
        (Literal::Int(1), Literal::Int(8)),
        (Literal::Int(3), Literal::Int(7)),
    ]));
    let down = state.down(value.clone()).unwrap();
    assert_eq!(down.up(), value);
}

#[test]
fn packed_function_rejects_a_total_function_missing_a_key() {
    let domain = Domain::function(
        func_attr(range!(3), PartialityAttr::Total, JectivityAttr::None),
        domain_int!(1..3),
        domain_int!(7..8),
    );
    let state = <FunctionPacked as ReprRule>::DomainLevel::init(domain).unwrap();
    let value = Literal::AbstractLiteral(AbstractLiteral::Function(vec![(
        Literal::Int(1),
        Literal::Int(8),
    )]));
    assert!(state.down(value).is_err());
}

#[test]
fn packed_function_partial_builds_a_cardinality_constraint() {
    let domain = Domain::function(
        func_attr(range!(2), PartialityAttr::Partial, JectivityAttr::None),
        domain_int!(1..3),
        domain_int!(7..8),
    );
    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (_, constraints) = FunctionPacked::init_for(&mut declaration).unwrap();
    // Exactly the `size` constraint: nothing else is structural for a plain partial function.
    assert_eq!(constraints.len(), 1);
}

#[test]
fn packed_function_bijective_builds_injective_and_surjective_constraints() {
    let domain = Domain::function(
        func_attr(range!(2), PartialityAttr::Total, JectivityAttr::Bijective),
        domain_int!(1..2),
        domain_int!(7..8),
    );
    let mut symbols = SymbolTable::new();
    let mut declaration = symbols.gen_find(&domain);
    let (_, constraints) = FunctionPacked::init_for(&mut declaration).unwrap();
    // One pairwise distinctness constraint, plus one coverage constraint per codomain value.
    assert_eq!(constraints.len(), 1 + 2);
}

/// Selecting an unavailable representation must report the failed lookup.
#[test]
fn typed_selection_reports_missing_representation() {
    let domain = Domain::set(SetAttr::new_min_max_size(1, 2), domain_int!(1..3));
    let mut reference = Reference::new(SymbolTable::new().gen_find(&domain));
    assert!(matches!(
        reference.select_repr::<SetExplicit>(),
        Err(conjure_cp::representation::ReprSelectError::DoesNotExist(
            ..
        ))
    ));
}

/// Once selected, a use keeps its representation even when two are available.
#[test]
fn typed_selection_reports_conflicting_representation() {
    use conjure_cp::settings::{Channelling, set_channelling};
    set_channelling(Channelling::Yes);
    let domain = Domain::set(SetAttr::new_min_max_size(1, 2), domain_int!(1..3));
    let mut decl = SymbolTable::new().gen_find(&domain);
    SetOccurrence::init_for(&mut decl).unwrap();
    SetExplicit::init_for(&mut decl).unwrap();
    let mut reference = Reference::new(decl);
    drop(reference.select_repr::<SetExplicit>().unwrap());
    assert!(matches!(
        reference.select_repr::<SetOccurrence>(),
        Err(conjure_cp::representation::ReprSelectError::AlreadySelected(_))
    ));
    assert!(reference.get_repr_as::<SetExplicit>().is_some());
}

/// An untagged generator may consult storage. A selected use cannot switch layouts.
#[test]
fn generator_lookup_respects_selection_through_aliases() {
    use conjure_cp::ast::{
        DeclarationPtr,
        ReprLookup::{Selected, SelectedOrStored},
    };
    use conjure_cp::settings::{Channelling, set_channelling};
    set_channelling(Channelling::Yes);
    let domain = Domain::set(SetAttr::new_min_max_size(1, 2), domain_int!(1..3));
    let mut decl = SymbolTable::new().gen_find(&domain);
    SetOccurrence::init_for(&mut decl).unwrap();
    SetExplicit::init_for(&mut decl).unwrap();
    let mut target = Reference::new(decl);
    let alias =
        |r: Reference| Reference::new(DeclarationPtr::new_value_letting(Name::user("a"), r.into()));
    let a = alias(target.clone());
    assert!(a.with_repr::<SetOccurrence, _>(Selected, |_| ()).is_none());
    assert!(
        a.with_repr::<SetOccurrence, _>(SelectedOrStored, |_| ())
            .is_some()
    );
    drop(target.select_repr::<SetExplicit>().unwrap());
    let b = alias(alias(target));
    for lookup in [Selected, SelectedOrStored] {
        assert!(b.with_repr::<SetExplicit, _>(lookup, |_| ()).is_some());
        assert!(b.with_repr::<SetOccurrence, _>(lookup, |_| ()).is_none());
    }
}

/// Change only the spelling of unordered values. Include repeated members
/// where the literal denotes a set, relation or graph.
fn respell(value: &Literal) -> Literal {
    value.transform(&|mut v| {
        if let Literal::AbstractLiteral(a) = &mut v {
            match a {
                AbstractLiteral::Set(xs) => reverse_and_repeat(xs),
                AbstractLiteral::Relation(rows) => reverse_and_repeat(rows),
                AbstractLiteral::Function(entries) => reverse_and_repeat(entries),
                AbstractLiteral::MSet(xs) => xs.reverse(),
                AbstractLiteral::Record(fields) => fields.reverse(),
                AbstractLiteral::Partition(parts) => {
                    parts.reverse();
                    for part in parts {
                        part.reverse();
                    }
                }
                AbstractLiteral::Permutation(cycles) => {
                    cycles.reverse();
                    for cycle in cycles {
                        if !cycle.is_empty() {
                            cycle.rotate_left(1);
                        }
                    }
                }
                _ => {}
            }
        }
        v
    })
}

/// Repeat an existing member without changing the collection's support.
fn reverse_and_repeat<T: Clone>(xs: &mut Vec<T>) {
    xs.reverse();
    if let Some(x) = xs.first() {
        xs.push(x.clone());
    }
}

/// Check both spellings of every value in a small finite domain.
fn check_round_trip<R: ReprRule>(domain: conjure_cp::ast::DomainPtr, expected: usize) {
    let state = R::DomainLevel::init(domain.clone()).unwrap();
    let values: Vec<_> = domain.values().unwrap().collect();
    assert_eq!(values.len(), expected, "{}", R::NAME);
    for value in values {
        for spelling in [value.clone(), respell(&value)] {
            assert!(value.essence_eq(&spelling));
            let result = state
                .down(spelling.clone())
                .unwrap_or_else(|e| panic!("{} rejected {spelling}: {e}", R::NAME))
                .up();
            assert!(
                result.essence_eq(&value),
                "{}: {spelling} became {result}",
                R::NAME
            );
        }
    }
}

/// Exercise all Minion layouts on the same small domains.
#[test]
fn small_domain_round_trips() {
    let pair = || domain_int!(1..2);
    let fields = || {
        vec![
            Field {
                name: Name::user("a"),
                value: Domain::bool(),
            },
            Field {
                name: Name::user("b"),
                value: pair(),
            },
        ]
    };
    macro_rules! check {
        ($domain:expr, $n:expr, $($layout:ty),+) => {{
            let domain = $domain;
            $(check_round_trip::<$layout>(domain.clone(), $n);)+
        }};
    }
    check!(
        Domain::matrix(Domain::bool(), vec![domain_int!(0..1)]),
        4,
        MatrixComponents,
        MatrixPacked
    );
    check!(
        Domain::tuple(vec![Domain::bool(), pair()]),
        4,
        TupleComponents,
        TuplePacked
    );
    check!(Domain::record(fields()), 4, RecordComponents, RecordPacked);
    check!(
        Domain::variant(fields()),
        4,
        VariantComponents,
        VariantPacked
    );
    check!(
        Domain::mset(MSetAttr::new_max_size(2), pair()),
        6,
        MSetCounts,
        MSetOccurrence,
        MSetPacked,
        MSetRepetition
    );
    check!(
        Domain::sequence(sequence_attr(range!(0..2)), pair()),
        7,
        SequenceExplicit,
        SequencePacked
    );
    check!(
        Domain::function(
            func_attr(range!(0..2), PartialityAttr::Partial, JectivityAttr::None),
            pair(),
            pair()
        ),
        9,
        FunctionExplicit,
        FunctionPacked,
        FunctionAsRelation
    );
    check!(
        Domain::partition(
            partition_attr(range!(1..3), range!(1..3), false),
            domain_int!(1..3)
        ),
        5,
        PartitionAsSet,
        PartitionOccurrence,
        PartitionPacked
    );
    check!(
        Domain::permutation(permutation_attr(range!(0..3)), domain_int!(1..3)),
        6,
        PermutationAsFunction
    );
    check!(
        Domain::function(
            func_attr(range!(0..2), PartialityAttr::Partial, JectivityAttr::None),
            Domain::set(SetAttr::new(range!(0..1)), domain_int!(1)),
            pair()
        ),
        9,
        FunctionExplicit,
        FunctionPacked,
        FunctionAsRelation
    );
}

/// A repeated member in a set literal occupies one slot.
#[test]
fn small_domain_set_round_trips() {
    let domain = Domain::set(SetAttr::new(range!(0..2)), domain_int!(1..2));
    check_round_trip::<SetExplicit>(domain.clone(), 4);
    check_round_trip::<SetOccurrence>(domain.clone(), 4);
    check_round_trip::<SetPacked>(domain, 4);
}

/// A repeated row in a relation literal occupies one slot.
#[test]
fn small_domain_relation_round_trips() {
    let domain = Domain::relation(
        RelAttr::<i32>::default(),
        vec![domain_int!(1..2), domain_int!(1..2)],
    );
    check_round_trip::<RelationPacked>(domain.clone(), 16);
    check_round_trip::<RelationOccurrence>(domain.clone(), 16);
    check_round_trip::<RelationAsSet>(domain, 16);
}
