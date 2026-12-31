//! Direct tests for the public derivation API: `derive_form`,
//! `derive_form_with_model`, `applicable_shapes`, `FormOptions`.
//! sq-lsp7k.1.1

use oxrdf::{NamedNode, Term};
use sparq_core::Graph;
use sparq_forms::{
    applicable_shapes, derive_form, derive_form_with_model, FormOptions, GroupKind, Mode,
    ShapeVia, Suitability, WidgetContext, WidgetRegistry, DASH,
};
use sparq_shacl::ShapesModel;

const PREFIXES: &str = r#"
  @prefix sh: <http://www.w3.org/ns/shacl#> .
  @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
  @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
  @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
  @prefix dash: <http://datashapes.org/dash#> .
  @prefix ex: <http://example.org/> .
"#;

fn g(ttl: &str) -> Graph {
    Graph::load_str(&format!("{PREFIXES}{ttl}"), "turtle").unwrap()
}

fn iri(s: &str) -> Term {
    Term::from(NamedNode::new_unchecked(format!("http://example.org/{s}")))
}

const PERSON_SHAPES: &str = r#"
  ex:PersonShape a sh:NodeShape ; sh:targetClass ex:Person ;
    sh:property [ sh:path ex:name ; sh:name "Name" ; sh:order 1 ;
                  sh:datatype xsd:string ; sh:minCount 1 ; sh:maxCount 1 ] ;
    sh:property [ sh:path ex:nick ; sh:name "Nickname" ; sh:order 2 ;
                  sh:datatype xsd:string ] .
"#;

const ALICE: &str = r#"
  ex:alice a ex:Person ; ex:name "Alice" ; ex:nick "Al" , "Ali" .
"#;

#[test]
fn derive_form_returns_fields_widgets_and_cardinality() {
    let form = derive_form(&g(ALICE), &g(PERSON_SHAPES), &iri("alice"), &FormOptions::default());
    assert_eq!(form.focus.value, "http://example.org/alice");
    assert_eq!(form.mode, Mode::Edit);
    assert_eq!(form.shape.as_ref().unwrap().value, "http://example.org/PersonShape");
    assert_eq!(form.shapes.len(), 1);
    assert_eq!(form.shapes[0].via, ShapeVia::TargetClass);

    // Default group first (both fields ungrouped), Other group holds rdf:type.
    assert_eq!(form.groups[0].kind, GroupKind::Default);
    let fields = &form.groups[0].fields;
    assert_eq!(fields.len(), 2);
    let name = &fields[0];
    assert_eq!(name.label, "Name");
    assert_eq!(name.order, Some(1.0));
    assert!(name.required, "sh:minCount 1 marks required");
    assert!(!name.multi, "sh:maxCount 1 removes the add affordance");
    assert!(name.editable);
    assert_eq!(name.widget.editor.as_deref(), Some(&*format!("{DASH}TextFieldEditor")));
    assert_eq!(name.widget.score, Some(10));
    assert_eq!(name.values.len(), 1);
    assert_eq!(name.values[0].term.value, "Alice");
    assert_eq!(name.constraints.min_count, Some(1));
    assert_eq!(name.constraints.datatype, vec!["http://www.w3.org/2001/XMLSchema#string"]);

    let nick = &fields[1];
    assert_eq!(nick.label, "Nickname");
    assert!(nick.multi && !nick.required);
    assert_eq!(nick.values.len(), 2);

    // rdf:type is off-shape → read-only field in the implicit Other group.
    let other = form.groups.last().unwrap();
    assert_eq!(other.kind, GroupKind::Other);
    assert_eq!(other.label.as_deref(), Some("Other properties"));
    let ty = &other.fields[0];
    assert_eq!(ty.label, "Type");
    assert!(!ty.editable);
    assert!(ty.widget.editor.is_none());
    assert_eq!(ty.widget.viewer.as_deref(), Some(&*format!("{DASH}LabelViewer")));
}

#[test]
fn derive_form_view_mode_has_no_editors() {
    let opts = FormOptions {
        mode: Mode::View,
        ..FormOptions::default()
    };
    let form = derive_form(&g(ALICE), &g(PERSON_SHAPES), &iri("alice"), &opts);
    let field = &form.groups[0].fields[0];
    assert!(field.widget.editor.is_none());
    assert!(field.widget.editor_alternatives.is_empty());
    assert!(!field.editable);
    assert_eq!(field.widget.viewer.as_deref(), Some(&*format!("{DASH}LiteralViewer")));
}

#[test]
fn derive_form_with_model_uses_custom_registry() {
    let data = g(ALICE);
    let shapes = g(PERSON_SHAPES);
    let model = ShapesModel::parse(&shapes);
    let mut registry = WidgetRegistry::dash();
    fn always_90(_: &WidgetContext) -> Suitability {
        Suitability::Score(90)
    }
    registry.register_editor("http://example.org/MegaEditor", always_90);
    let form = derive_form_with_model(
        &data,
        &shapes,
        &model,
        &iri("alice"),
        &FormOptions::default(),
        &registry,
    );
    let field = &form.groups[0].fields[0];
    assert_eq!(field.widget.editor.as_deref(), Some("http://example.org/MegaEditor"));
    assert_eq!(field.widget.score, Some(90));
    // The DASH pick demoted to first alternative.
    assert_eq!(field.widget.editor_alternatives[0], format!("{DASH}TextFieldEditor"));
}

#[test]
fn applicable_shapes_covers_target_kinds_and_subclass_closure() {
    // ex:Student ⊑ ex:Person in the DATA graph (SHACL instance semantics);
    // one shape by class target, one by dash:applicableToClass, one by node.
    let shapes_ttl = r#"
      ex:PersonShape a sh:NodeShape ; sh:targetClass ex:Person .
      ex:AuditShape a sh:NodeShape ; dash:applicableToClass ex:Student .
      ex:BobShape a sh:NodeShape ; sh:targetNode ex:bob .
      ex:OffShape a sh:NodeShape ; sh:targetClass ex:Unrelated .
      ex:SleepyShape a sh:NodeShape ; sh:targetClass ex:Person ; sh:deactivated true .
    "#;
    let data_ttl = r#"
      ex:Student rdfs:subClassOf ex:Person .
      ex:bob a ex:Student ; ex:name "Bob" .
    "#;
    let data = g(data_ttl);
    let shapes = g(shapes_ttl);
    let model = ShapesModel::parse(&shapes);
    let choices = applicable_shapes(&data, &shapes, &model, &iri("bob"));
    let summary: Vec<(&str, ShapeVia)> = choices
        .iter()
        .map(|c| (c.shape.value.as_str(), c.via))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("http://example.org/BobShape", ShapeVia::TargetNode),
            ("http://example.org/PersonShape", ShapeVia::TargetClass),
            ("http://example.org/AuditShape", ShapeVia::ApplicableToClass),
        ],
        "strongest rationale first; OffShape must not apply; deactivated SleepyShape \
         suppressed; subclass closure honoured"
    );
}

#[test]
fn explicit_shape_option_wins_and_is_marked() {
    let shapes_ttl = r#"
      ex:PersonShape a sh:NodeShape ; sh:targetClass ex:Person ;
        sh:property [ sh:path ex:name ] .
      ex:UntargetedShape a sh:NodeShape ;
        sh:property [ sh:path ex:nick ; sh:name "Nick only" ] .
    "#;
    let opts = FormOptions {
        shape: Some(iri("UntargetedShape")),
        ..FormOptions::default()
    };
    let form = derive_form(&g(ALICE), &g(shapes_ttl), &iri("alice"), &opts);
    assert_eq!(form.shape.as_ref().unwrap().value, "http://example.org/UntargetedShape");
    assert_eq!(form.shapes[0].via, ShapeVia::Explicit);
    assert_eq!(form.groups[0].fields[0].label, "Nick only");
}

#[test]
fn inverse_path_yields_incoming_reference_field() {
    let shapes_ttl = r#"
      ex:PersonShape a sh:NodeShape ; sh:targetClass ex:Person ;
        sh:property [ sh:path [ sh:inversePath ex:knows ] ; sh:name "Known by" ] .
    "#;
    let data_ttl = r#"
      ex:alice a ex:Person .
      ex:bob ex:knows ex:alice .
      ex:carol ex:knows ex:alice .
    "#;
    let form = derive_form(&g(data_ttl), &g(shapes_ttl), &iri("alice"), &FormOptions::default());
    let field = &form.groups[0].fields[0];
    assert!(field.inverse);
    assert_eq!(field.path, "^(<http://example.org/knows>)");
    let mut incoming: Vec<&str> = field.values.iter().map(|v| v.term.value.as_str()).collect();
    incoming.sort_unstable();
    assert_eq!(incoming, vec!["http://example.org/bob", "http://example.org/carol"]);
}

#[test]
fn explicit_dash_editor_overrides_scoring() {
    let shapes_ttl = r#"
      ex:PersonShape a sh:NodeShape ; sh:targetClass ex:Person ;
        sh:property [ sh:path ex:name ; sh:datatype xsd:string ;
                      dash:editor dash:TextAreaEditor ] .
    "#;
    let form = derive_form(&g(ALICE), &g(shapes_ttl), &iri("alice"), &FormOptions::default());
    let field = &form.groups[0].fields[0];
    assert!(field.widget.explicit);
    assert_eq!(field.widget.editor.as_deref(), Some(&*format!("{DASH}TextAreaEditor")));
    assert!(field.widget.score.is_none(), "explicit declarations carry no score");
    // The auto pick (TextFieldEditor) is offered as an alternative instead.
    assert!(field
        .widget
        .editor_alternatives
        .contains(&format!("{DASH}TextFieldEditor")));
}

#[test]
fn fractional_order_and_groups_sort_fields_and_groups() {
    let shapes_ttl = r#"
      ex:MainGroup a sh:PropertyGroup ; rdfs:label "Main" ; sh:order 0 .
      ex:ExtraGroup a sh:PropertyGroup ; rdfs:label "Extra" ; sh:order 1 .
      ex:PersonShape a sh:NodeShape ; sh:targetClass ex:Person ;
        sh:property [ sh:path ex:b ; sh:name "B" ; sh:order 2 ; sh:group ex:MainGroup ] ;
        sh:property [ sh:path ex:mid ; sh:name "Mid" ; sh:order 1.5 ; sh:group ex:MainGroup ] ;
        sh:property [ sh:path ex:a ; sh:name "A" ; sh:order 1 ; sh:group ex:MainGroup ] ;
        sh:property [ sh:path ex:x ; sh:name "X" ; sh:group ex:ExtraGroup ] ;
        sh:property [ sh:path ex:loose ; sh:name "Loose" ] .
    "#;
    let form = derive_form(&g(ALICE), &g(shapes_ttl), &iri("alice"), &FormOptions::default());
    // Ungrouped fields render first, then groups by sh:order.
    assert_eq!(form.groups[0].kind, GroupKind::Default);
    assert_eq!(form.groups[0].fields[0].label, "Loose");
    assert_eq!(form.groups[1].label.as_deref(), Some("Main"));
    assert_eq!(form.groups[1].order, Some(0.0));
    let labels: Vec<&str> = form.groups[1].fields.iter().map(|f| f.label.as_str()).collect();
    assert_eq!(labels, vec!["A", "Mid", "B"], "fractional sh:order 1.5 sorts between 1 and 2");
    assert_eq!(form.groups[2].label.as_deref(), Some("Extra"));
}

#[test]
fn deactivated_property_shape_is_suppressed() {
    let shapes_ttl = r#"
      ex:PersonShape a sh:NodeShape ; sh:targetClass ex:Person ;
        sh:property [ sh:path ex:name ; sh:name "Name" ] ;
        sh:property [ sh:path ex:secret ; sh:name "Secret" ; sh:deactivated true ] .
    "#;
    let form = derive_form(&g(ALICE), &g(shapes_ttl), &iri("alice"), &FormOptions::default());
    let labels: Vec<&str> = form
        .groups
        .iter()
        .flat_map(|g| g.fields.iter().map(|f| f.label.as_str()))
        .collect();
    assert!(labels.contains(&"Name"));
    assert!(!labels.contains(&"Secret"));
}

#[test]
fn nested_sh_node_recurses_and_cycles_terminate() {
    let shapes_ttl = r#"
      ex:PersonShape a sh:NodeShape ; sh:targetClass ex:Person ;
        sh:property [ sh:path ex:friend ; sh:name "Friend" ; sh:node ex:PersonShape ] .
    "#;
    // alice → bob → alice: a data cycle over the same recursive shape.
    let data_ttl = r#"
      ex:alice a ex:Person ; ex:friend ex:bob .
      ex:bob a ex:Person ; ex:friend ex:alice .
    "#;
    let form = derive_form(&g(data_ttl), &g(shapes_ttl), &iri("alice"), &FormOptions::default());
    let friend = &form.groups[0].fields[0];
    assert_eq!(friend.widget.editor.as_deref(), Some(&*format!("{DASH}DetailsEditor")));
    let nested = friend.values[0].nested.as_ref().expect("nested sub-form for bob");
    assert_eq!(nested.focus.value, "http://example.org/bob");
    // bob's nested form points back at alice — recursion terminated (either by
    // the visiting guard or max_depth), so SOME ancestor stops nesting.
    let mut depth = 0;
    let mut cur = Some(nested.as_ref());
    while let Some(f) = cur {
        depth += 1;
        assert!(depth <= 4, "unbounded sh:node recursion");
        cur = f
            .groups
            .first()
            .and_then(|g| g.fields.first())
            .and_then(|fl| fl.values.first())
            .and_then(|v| v.nested.as_deref());
    }
}

#[test]
fn form_options_default_values() {
    let opts = FormOptions::default();
    assert_eq!(opts.mode, Mode::Edit);
    assert!(opts.role.is_none() && opts.shape.is_none());
    assert_eq!(opts.max_depth, 3);
}

// ---- dash presentation flags: hidden / readOnly / defaultValue -------------
// sq-lsp7k.1.5

const FLAGGABLE_SHAPES: &str = r#"
  ex:PersonShape a sh:NodeShape ; sh:targetClass ex:Person ;
    sh:property ex:nameProp ; sh:property ex:secretProp ; sh:property ex:codeProp .
  ex:nameProp sh:path ex:name ; sh:name "Name" ; sh:order 1 .
  ex:secretProp sh:path ex:secret ; sh:name "Secret" ; sh:order 2 .
  ex:codeProp sh:path ex:code ; sh:name "Code" ; sh:order 3 .
"#;

const PRESENTATION_FLAGS: &str = r#"
  ex:secretProp dash:hidden true .
  ex:codeProp dash:readOnly true ; sh:defaultValue ex:draft .
  ex:nameProp sh:defaultValue "Anon" .
"#;

#[test]
fn dash_hidden_readonly_and_default_value_surface_on_fields() {
    let shapes = g(&format!("{FLAGGABLE_SHAPES}{PRESENTATION_FLAGS}"));
    let form = derive_form(&g(ALICE), &shapes, &iri("alice"), &FormOptions::default());
    assert_eq!(form.mode, Mode::Edit);
    let fields = &form.groups[0].fields;
    let by = |label: &str| fields.iter().find(|f| f.label == label).unwrap();

    // dash:hidden true → flagged; the field still derives (the RENDERER omits it).
    let secret = by("Secret");
    assert!(secret.hidden);
    assert!(secret.editable, "dash:hidden does not imply read-only");

    // dash:readOnly true → editable=false even though the form is in Edit mode.
    let code = by("Code");
    assert!(!code.editable, "dash:readOnly true forces read-only in Mode::Edit");
    assert!(!code.hidden);

    // sh:defaultValue terms carried verbatim (literal and IRI kinds).
    let name = by("Name");
    assert!(!name.hidden && name.editable);
    let dv = name.default_value.as_ref().expect("literal default");
    assert_eq!((dv.kind.as_str(), dv.value.as_str()), ("literal", "Anon"));
    let dv = code.default_value.as_ref().expect("IRI default");
    assert_eq!(
        (dv.kind.as_str(), dv.value.as_str()),
        ("iri", "http://example.org/draft")
    );
    assert!(secret.default_value.is_none());
}

#[test]
fn presentation_flags_are_additive_stripping_them_recovers_plain() {
    let data = g(ALICE);
    let opts = FormOptions::default();
    let plain = derive_form(&data, &g(FLAGGABLE_SHAPES), &iri("alice"), &opts);

    // Shapes WITHOUT the statements serialize with none of the new keys
    // (goldens separately pin the flag-free JSON byte-for-byte).
    let json = serde_json::to_string(&plain).unwrap();
    assert!(!json.contains("\"hidden\"") && !json.contains("\"default_value\""));

    // Resetting the additive flags must recover the exact plain description:
    // presentation flags cannot perturb widgets, constraints, values, or layout.
    let flagged_shapes = g(&format!("{FLAGGABLE_SHAPES}{PRESENTATION_FLAGS}"));
    let mut stripped = derive_form(&data, &flagged_shapes, &iri("alice"), &opts);
    for field in stripped.groups.iter_mut().flat_map(|group| &mut group.fields) {
        field.hidden = false;
        field.default_value = None;
        if field.label == "Code" {
            field.editable = true; // undo dash:readOnly
        }
    }
    assert_eq!(stripped, plain);
}

#[test]
fn role_is_echoed_and_focus_without_shapes_is_all_other() {
    let opts = FormOptions {
        role: Some("expert".into()),
        ..FormOptions::default()
    };
    // No shape applies: everything lands read-only in the Other group.
    let form = derive_form(&g(ALICE), &g(""), &iri("alice"), &opts);
    assert_eq!(form.role.as_deref(), Some("expert"));
    assert!(form.shape.is_none() && form.shapes.is_empty());
    assert_eq!(form.groups.len(), 1);
    assert_eq!(form.groups[0].kind, GroupKind::Other);
    assert!(form.groups[0].fields.iter().all(|f| !f.editable));
}

#[test]
fn deriving_a_form_stops_when_the_enclosing_budget_runs_out() {
    let (data, shapes) = (g(ALICE), g(PERSON_SHAPES));
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let budget = sparq_engine::QueryBudget { cancel: Some(cancel.clone()), ..Default::default() };
    let mut forms = Vec::new();
    let result = sparq_shacl::with_query_budget(budget, |_| {
        for stop in [false, true] {
            cancel.store(stop, std::sync::atomic::Ordering::Relaxed);
            forms.push(derive_form(&data, &shapes, &iri("alice"), &FormOptions::default()));
        }
    });
    assert!(result.is_err());
    assert!(forms[0].validation.is_empty() && !forms[0].groups.is_empty());
    assert!(forms[1].validation.len() == 1 && forms[1].groups.is_empty());
}

/// The form of `ex:x` for one property shape on `ex:p`.
fn one_field(constraints: &str, data: &str) -> sparq_forms::FormField {
    let shapes = g(&format!(
        "ex:S a sh:NodeShape ; sh:targetNode ex:x ; sh:property [ sh:path ex:p ; {constraints} ] ."
    ));
    let form = derive_form(&g(data), &shapes, &iri("x"), &FormOptions::default());
    form.groups[0].fields[0].clone()
}

fn editor(field: &sparq_forms::FormField) -> &str {
    let editor = field.widget.editor.as_deref().unwrap_or_default();
    editor.strip_prefix(DASH).unwrap_or(editor)
}

#[test]
fn an_empty_date_field_gets_the_picker_a_filled_one_has() {
    for (datatype, value, picker) in [
        ("xsd:date", "2026-01-02", "DatePickerEditor"),
        (
            "xsd:dateTime",
            "2026-01-02T03:04:05",
            "DateTimePickerEditor",
        ),
    ] {
        let filled = format!("ex:x ex:p \"{value}\"^^{datatype} .");
        for data in ["", &filled] {
            let field = one_field(&format!("sh:datatype {datatype}"), data);
            assert_eq!(editor(&field), picker, "{datatype} with {data:?}");
            let text = format!("{DASH}TextFieldEditor");
            assert!(field.widget.editor_alternatives.contains(&text));
        }
    }
    // Text is allowed as well, so a picker would shut it out.
    let either = "sh:or ( [ sh:datatype xsd:date ] [ sh:datatype xsd:string ] )";
    assert_eq!(editor(&one_field(either, "")), "TextFieldEditor");
    let either = "sh:datatype ( xsd:date xsd:string )";
    assert_eq!(editor(&one_field(either, "")), "TextFieldEditor");
}

#[test]
fn a_closed_list_of_values_is_chosen_from() {
    for (constraints, value) in [
        ("sh:class ex:Country ; sh:in ( ex:fr ex:de )", "ex:fr"),
        ("sh:nodeKind sh:IRI ; sh:in ( ex:fr ex:de )", "ex:fr"),
        (
            "sh:datatype xsd:date ; sh:in ( \"2026-01-01\"^^xsd:date \"2026-07-01\"^^xsd:date )",
            "\"2026-01-01\"^^xsd:date",
        ),
        ("sh:datatype xsd:boolean ; sh:in ( true )", "true"),
        ("sh:in ( \"yes\"@en \"oui\"@fr )", "\"yes\"@en"),
    ] {
        for data in [String::new(), format!("ex:x ex:p {value} .")] {
            let field = one_field(constraints, &data);
            assert_eq!(editor(&field), "EnumSelectEditor", "{constraints} {data}");
        }
    }
}

#[test]
fn plain_text_can_get_a_language_where_both_are_allowed() {
    let both = "sh:datatype ( xsd:string rdf:langString )";
    for data in ["", "ex:x ex:p \"hello\" .", "ex:x ex:p \"hello\"@en ."] {
        assert_eq!(
            editor(&one_field(both, data)),
            "TextFieldWithLangEditor",
            "{data}"
        );
    }
    assert_eq!(
        editor(&one_field(
            "sh:datatype xsd:string",
            "ex:x ex:p \"hello\" ."
        )),
        "TextFieldEditor"
    );
}

#[test]
fn a_field_that_takes_no_literal_gets_no_text_editor() {
    for (kinds, expected) in [
        ("sh:BlankNodeOrIRI", "AutoCompleteEditor"),
        ("( sh:BlankNode sh:IRI )", "URIEditor"),
        ("sh:BlankNode", ""),
    ] {
        let field = one_field(&format!("sh:nodeKind {kinds}"), "");
        assert_eq!(editor(&field), expected, "{kinds}");
        for literal in ["TextFieldEditor", "BooleanSelectEditor"] {
            let literal = format!("{DASH}{literal}");
            assert!(
                !field.widget.editor_alternatives.contains(&literal),
                "{kinds}"
            );
        }
    }
    for kinds in ["sh:IRIOrLiteral", "sh:BlankNodeOrLiteral", "sh:Literal"] {
        let field = one_field(&format!("sh:nodeKind {kinds}"), "");
        assert_eq!(editor(&field), "TextFieldEditor", "{kinds}");
    }
}

#[test]
fn an_iri_without_a_local_name_is_its_own_label() {
    let data = g("ex:x <http://example.org/vocab/name/> 1 ; <http://example.org/age#> 2 .");
    let form = derive_form(&data, &g(""), &iri("x"), &FormOptions::default());
    let labels: Vec<&str> = form
        .groups
        .iter()
        .flat_map(|group| &group.fields)
        .map(|field| field.label.as_str())
        .collect();
    assert_eq!(
        labels,
        ["http://example.org/age#", "http://example.org/vocab/name/"]
    );
}

#[test]
fn every_constraint_a_field_can_have_is_described() {
    let described = |constraints: &str| {
        let field = one_field(constraints, "ex:x ex:p 1 .");
        serde_json::to_value(field.constraints).unwrap()
    };
    let node = |local: &str| serde_json::json!({"kind": "iri", "value": format!("http://example.org/{local}")});
    let integer = |value: &str| {
        let datatype = "http://www.w3.org/2001/XMLSchema#integer";
        serde_json::json!({"kind": "literal", "value": value, "datatype": datatype})
    };
    assert_eq!(
        described(
            "sh:minCount 1 ; sh:maxCount 9 ; sh:minLength 2 ; sh:maxLength 8 ;
             sh:minInclusive 3 ; sh:maxInclusive 7 ; sh:minExclusive 4 ; sh:maxExclusive 6 ;
             sh:pattern 'a' ; sh:flags 'i' ; sh:languageIn ( 'en' 'nl' ) ; sh:uniqueLang true"
        ),
        serde_json::json!({
            "min_count": 1, "max_count": 9, "min_length": 2, "max_length": 8,
            "min_inclusive": integer("3"), "max_inclusive": integer("7"),
            "min_exclusive": integer("4"), "max_exclusive": integer("6"),
            "pattern": "a", "pattern_flags": "i",
            "language_in": ["en", "nl"], "unique_lang": true
        })
    );
    assert_eq!(
        described(
            "sh:class ( ex:A ex:B ) ; sh:class ex:C ; sh:rootClass ex:R ; sh:singleLine true ;
             sh:in ( ex:u ex:v ) ; sh:node ex:S ; sh:nodeKind sh:IRI"
        ),
        serde_json::json!({
            "class": [node("A"), node("B"), node("C")], "root_class": node("R"),
            "single_line": true, "in_values": [node("u"), node("v")], "node_shape": node("S"),
            "node_kind": ["http://www.w3.org/ns/shacl#IRI"]
        })
    );
    // Unions inside unions are described up to two levels.
    let deep = "sh:or ( [ sh:minLength 1 ; sh:or ( [ sh:minLength 2 ; sh:or ( [ sh:minLength 3 ] ) ] ) ] )";
    assert_eq!(
        described(deep),
        serde_json::json!({"or": [{"min_length": 1, "or": [{"min_length": 2}]}]})
    );
}

#[test]
fn a_shape_with_several_targets_applies_for_its_strongest_reason() {
    let data = g("ex:alice a ex:Person ; ex:name 'Alice' .");
    let reason = |shape: &str| {
        let shapes = g(&format!("ex:Person a sh:NodeShape ; {shape} ."));
        let choices =
            applicable_shapes(&data, &shapes, &ShapesModel::parse(&shapes), &iri("alice"));
        choices.iter().map(|choice| choice.via).collect::<Vec<_>>()
    };
    let class = "a <http://www.w3.org/2000/01/rdf-schema#Class>";
    // One that does not match does not hide the next one.
    assert_eq!(
        reason("sh:targetNode ex:bob ; sh:targetClass ex:Person"),
        [ShapeVia::TargetClass]
    );
    assert_eq!(
        reason("sh:targetSubjectsOf ex:name"),
        [ShapeVia::TargetSubjectsOf]
    );
    assert_eq!(
        reason(&format!("sh:targetSubjectsOf ex:name ; {class}")),
        [ShapeVia::TargetClass]
    );
    assert_eq!(
        reason(&format!(
            "sh:targetClass ex:Person ; sh:targetSubjectsOf ex:name ; {class}"
        )),
        [ShapeVia::TargetClass]
    );
}

#[test]
fn an_explicit_shape_is_listed_once_and_only_if_it_exists() {
    let shapes = g(PERSON_SHAPES);
    for (shape, via) in [
        ("PersonShape", vec![ShapeVia::TargetClass]),
        ("Missing", vec![ShapeVia::TargetClass]),
    ] {
        let opts = FormOptions {
            shape: Some(iri(shape)),
            ..FormOptions::default()
        };
        let form = derive_form(&g(ALICE), &shapes, &iri("alice"), &opts);
        let listed: Vec<_> = form.shapes.iter().map(|choice| choice.via).collect();
        assert_eq!(listed, via, "{shape}");
        assert_eq!(form.shape.is_some(), shape == "PersonShape");
    }
}

#[test]
fn sub_forms_end_at_the_maximum_depth_and_where_the_data_repeats() {
    let shapes = g("ex:S a sh:NodeShape ; sh:targetNode ex:n0 ;
        sh:property [ sh:path ex:next ; sh:node ex:S ] .");
    let depth = |data: &str, max_depth: usize| {
        let opts = FormOptions {
            max_depth,
            ..FormOptions::default()
        };
        let form = derive_form(&g(data), &shapes, &iri("n0"), &opts);
        let mut depth = 0;
        let mut part = form.groups[0].fields[0].values[0].nested.clone();
        while let Some(form) = part {
            depth += 1;
            part = form.groups[0].fields[0]
                .values
                .first()
                .and_then(|value| value.nested.clone());
        }
        depth
    };
    let chain: String = (0..6)
        .map(|i| format!("ex:n{i} ex:next ex:n{} . ", i + 1))
        .collect();
    for max_depth in [0, 1, 3] {
        assert_eq!(depth(&chain, max_depth), max_depth);
    }
    assert_eq!(depth("ex:n0 ex:next ex:n1 . ex:n1 ex:next ex:n0 .", 9), 2);
    // A literal is no part, whatever the shape says.
    assert_eq!(depth("ex:n0 ex:next 'text' .", 3), 0);
}

#[test]
fn an_inverse_field_is_named_after_its_predicate() {
    let shapes = g("ex:S a sh:NodeShape ; sh:targetNode ex:x ;
        sh:property [ sh:path [ sh:inversePath ex:owner ] ] .
        ex:owner rdfs:label 'Owner' ; rdfs:comment 'Who has it' .");
    let form = derive_form(
        &g("ex:y ex:owner ex:x ."),
        &shapes,
        &iri("x"),
        &FormOptions::default(),
    );
    let field = &form.groups[0].fields[0];
    assert_eq!(
        (field.label.as_str(), field.description.as_deref()),
        ("Owner", Some("Who has it"))
    );
}

/// Labels of unnamed nodes differ at each load, so none of them may reach a form.
#[test]
fn a_form_does_not_show_the_labels_of_unnamed_shapes_and_terms() {
    let shapes = "ex:S a sh:NodeShape ; sh:targetNode ex:x ; sh:property [ sh:path ex:p ;
        sh:node [ sh:property [ sh:path ex:q ] ] ; sh:class [ a ex:C ] ; sh:in ( [] ) ; sh:rootClass [] ;
        sh:or ( [ sh:node [ sh:path ex:r ] ] ) ; sh:defaultValue [] ] .";
    let derive = || {
        derive_form(
            &g("ex:x ex:p [ ex:q [] ] ."),
            &g(shapes),
            &iri("x"),
            &FormOptions::default(),
        )
    };
    let form = derive();
    assert_eq!(form, derive());
    let constraints = &form.groups[0].fields[0].constraints;
    let branch = &constraints.or[0].node_shape;
    let named = [&constraints.node_shape, branch].map(|shape| shape.clone().unwrap().value);
    assert!(
        named
            .iter()
            .all(|label| label.starts_with('b') && label.len() < 4),
        "{named:?}"
    );
}
