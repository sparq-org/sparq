//! The derivation engine: (data graph, shapes graph, focus node, options) →
//! [`FormDescription`]. sq-lsp7k.1.1

use crate::description::{
    ClassChoice, Constraints, FormDescription, FormField, FormGroup, FormValue, GroupKind,
    Instantiable, Mode, ShapeChoice, ShapeVia, TermRef, WidgetChoice,
};
use crate::sort::{sort_by, sort_by_key};
use crate::widgets::{WidgetContext, WidgetRegistry};
use crate::FormOptions;
use oxrdf::Term;
use sparq_shacl::model::{Component, Shape, ShapesModel, Target};
use sparq_shacl::view::GraphView;
use sparq_shacl::Path;
use std::collections::HashSet;

const SH: &str = "http://www.w3.org/ns/shacl#";
const DASH: &str = "http://datashapes.org/dash#";
const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
pub(crate) const RDFS_LABEL: &str = "http://www.w3.org/2000/01/rdf-schema#label";
const RDFS_SUBCLASS_OF: &str = "http://www.w3.org/2000/01/rdf-schema#subClassOf";
pub(crate) const RDF_REIFIES: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies";
const RDFS_COMMENT: &str = "http://www.w3.org/2000/01/rdf-schema#comment";

pub(crate) fn sh(local: &str) -> String {
    format!("{SH}{local}")
}

pub(crate) fn dash(local: &str) -> String {
    format!("{DASH}{local}")
}

/// Nested-recursion guard: (property-shape index, focus term) pairs currently
/// being derived — re-entry means a shapes-graph cycle over the same value. An
/// annotation has no property shape.
#[derive(Default)]
struct Visiting {
    open: HashSet<(Option<usize>, Term)>,
    /// Sub-forms derived so far, against [`MAX_SUB_FORMS`].
    sub_forms: usize,
    cut: bool,
    /// Values, constraint terms and shapes described so far, against [`MAX_PARTS`].
    parts: usize,
    /// The bytes of text copied into the form so far, against [`MAX_TEXT`].
    text: usize,
    /// Why derivation stopped early. The form is then incomplete.
    stopped: Option<String>,
}

impl Visiting {
    /// Whether there is room for one more sub-form; says so in the form if not.
    fn room(&mut self) -> bool {
        self.cut |= self.sub_forms == MAX_SUB_FORMS;
        self.sub_forms < MAX_SUB_FORMS && self.spend(0)
    }

    /// Makes room for `parts` more, or stops the derivation if the form gets too large
    /// or the enclosing query budget has run out.
    fn spend(&mut self, parts: usize) -> bool {
        if self.stopped.is_none() {
            self.parts = self.parts.saturating_add(parts);
            self.stopped = if self.parts > MAX_PARTS {
                Some(format!("The form has more than {MAX_PARTS} parts"))
            } else {
                sparq_shacl::with_query_budget(Default::default(), |_| ()).err()
            };
        }
        self.stopped.is_none()
    }

    /// Makes room for copies of `texts`, like [`Self::spend`].
    fn copy<'t>(&mut self, texts: impl IntoIterator<Item = &'t str>) -> bool {
        let bytes = texts.into_iter().map(str::len).fold(0, usize::saturating_add);
        self.text = self.text.saturating_add(bytes);
        if self.text > MAX_TEXT {
            self.stopped.get_or_insert_with(|| {
                format!("The form has more than {} MiB of text", MAX_TEXT >> 20)
            });
        }
        self.stopped.is_none()
    }
}

/// The texts of `term`. That of a triple term is about as long as its rendering.
fn texts(term: &Term) -> impl Iterator<Item = &str> {
    let mut next = Some(term);
    let parts = std::iter::from_fn(move || {
        let term = next.take()?;
        Some(match term {
            Term::NamedNode(n) => [n.as_str(), "", ""],
            Term::BlankNode(n) => [n.as_str(), "", ""],
            Term::Literal(l) => [l.value(), l.datatype().as_str(), l.language().unwrap_or("")],
            Term::Triple(t) => {
                next = Some(&t.object);
                let subject = match &t.subject {
                    oxrdf::NamedOrBlankNode::NamedNode(n) => n.as_str(),
                    oxrdf::NamedOrBlankNode::BlankNode(n) => n.as_str(),
                };
                [subject, t.predicate.as_str(), ""]
            }
        })
    });
    parts.flatten()
}

/// Parts that link to each other multiply at every level, so depth alone does
/// not bound the size of a form.
const MAX_SUB_FORMS: usize = 500;

/// Every property shape over the same path describes the same values again, and every
/// shape that names a list its members, so neither input bounds the size of a form.
const MAX_PARTS: usize = 100_000;

/// Many of those parts can be one long text of the input.
pub(crate) const MAX_TEXT: usize = if cfg!(test) { 1 << 23 } else { 1 << 27 };

pub(crate) fn applicable(
    data: &GraphView,
    shapes: &GraphView,
    model: &ShapesModel,
    focus: &Term,
) -> Vec<ShapeChoice> {
    applicable_while(data, shapes, model, focus, |_| true)
}

/// [`applicable`], given up once `go_on` says so. It is called for each node shape, with the
/// choice that the one before gave, if any.
fn applicable_while(
    data: &GraphView,
    shapes: &GraphView,
    model: &ShapesModel,
    focus: &Term,
    mut go_on: impl FnMut(Option<&ShapeChoice>) -> bool,
) -> Vec<ShapeChoice> {
    let mut out: Vec<(u8, String, ShapeChoice)> = Vec::new();
    let mut seen = 0;
    for shape in &model.shapes {
        // Only node shapes enter the switcher; property shapes are fields.
        if shape.path.is_some() || shape.deactivated {
            continue;
        }
        if !go_on(out.get(seen).map(|(_, _, choice)| choice)) {
            break;
        }
        seen = out.len();
        if let Some(via) = target_of(data, shapes, shape, focus) {
            // Strongest rationale first; the FIRST choice becomes the default
            // selected shape.
            let rank = via_rank(via);
            let choice = ShapeChoice {
                shape: TermRef::from_term(&shape.node),
                label: shape_label(shapes, &shape.node),
                via,
            };
            out.push((rank, shape.node.to_string(), choice));
        }
    }
    // Deterministic switcher order: rationale rank, then the node's text.
    sort_by(&mut out, |a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    out.into_iter().map(|(_, _, c)| c).collect()
}

/// Why `shape` applies to `focus`, if it does.
pub(crate) fn target_of(
    data: &GraphView,
    shapes: &GraphView,
    shape: &Shape,
    focus: &Term,
) -> Option<ShapeVia> {
    let mut via: Option<ShapeVia> = None;
    for t in &shape.targets {
        let matched = match t {
            Target::Node(n) if n == focus => Some(ShapeVia::TargetNode),
            Target::Class(c) | Target::ImplicitClass(c) if data.is_instance_of(focus, c) => {
                Some(ShapeVia::TargetClass)
            }
            // sq-vfcxv: predicate targets DO drive applicability —
            // the focus node is a subject (resp. object) of the predicate in
            // the data graph — but rank below the class-based rationales.
            Target::SubjectsOf(p) if !data.objects(focus, p).is_empty() => {
                Some(ShapeVia::TargetSubjectsOf)
            }
            Target::ObjectsOf(p) if !data.subjects(p, focus).is_empty() => {
                Some(ShapeVia::TargetObjectsOf)
            }
            // sh:targetWhere / SPARQL-valued targets need a conformance
            // check (resp. a node-expression evaluation) that sparq-shacl
            // does not expose publicly — still skipped, see the crate docs.
            _ => None,
        };
        via = stronger(via, matched);
        if via == Some(ShapeVia::TargetNode) {
            break; // strongest rationale
        }
    }
    // dash:applicableToClass outranks the predicate targets, so it is still
    // consulted when only one of those matched. sq-vfcxv
    if via.is_none_or(|v| via_rank(v) > via_rank(ShapeVia::ApplicableToClass))
        && shapes
            .objects(&shape.node, &dash("applicableToClass"))
            .iter()
            .any(|c| data.is_instance_of(focus, c))
    {
        via = Some(ShapeVia::ApplicableToClass);
    }
    via
}

/// Switcher strength of a rationale — LOWER sorts first. An explicit node
/// target beats a class target, which beats `dash:applicableToClass`, which
/// beats the predicate targets (`sh:targetSubjectsOf` then
/// `sh:targetObjectsOf`). sq-vfcxv
fn via_rank(via: ShapeVia) -> u8 {
    match via {
        ShapeVia::TargetNode => 0,
        ShapeVia::TargetClass => 1,
        ShapeVia::ApplicableToClass => 2,
        ShapeVia::TargetSubjectsOf => 3,
        ShapeVia::TargetObjectsOf => 4,
        ShapeVia::Explicit => 0, // unreachable in `applicable` (inserted by derive)
    }
}

/// The stronger of two rationales for the SAME shape — one shape may carry
/// several matching targets, and the switcher reports the strongest.
fn stronger(a: Option<ShapeVia>, b: Option<ShapeVia>) -> Option<ShapeVia> {
    match (a, b) {
        (Some(a), Some(b)) if via_rank(b) < via_rank(a) => Some(b),
        (Some(a), _) => Some(a),
        (None, b) => b,
    }
}

/// Derives the form, and says why if it had to stop early.
pub(crate) fn derive(
    data: &GraphView,
    shapes: &GraphView,
    model: &ShapesModel,
    focus: &Term,
    opts: &FormOptions,
    registry: &WidgetRegistry,
) -> (FormDescription, Option<String>) {
    let mut visiting = Visiting::default();
    let mut form = derive_inner(
        data,
        shapes,
        model,
        focus,
        opts,
        registry,
        0,
        &mut visiting,
    );
    form.sub_forms_cut = visiting.cut;
    (form, visiting.stopped)
}

// ---- deterministic blank-node renaming over the emitted description ---------

/// Parser-generated blank-node labels are random (anonymous `[ … ]` shapes get a
/// fresh id per parse), so rename every blank node in first-encounter order: the
/// description becomes DETERMINISTIC for identical inputs (the golden-file
/// contract), and no meaningless parser ids leak to renderers. Validation comes
/// last, so that attaching it cannot renumber the rest.
pub(crate) fn rename_blank_nodes(
    form: &mut FormDescription,
) -> std::collections::HashMap<String, String> {
    let mut names: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    normalize_form(form, &mut names);
    #[cfg(feature = "review")]
    normalize_validation(form, &mut names);
    names
}

#[cfg(feature = "review")]
fn normalize_validation(
    form: &mut FormDescription,
    names: &mut std::collections::HashMap<String, String>,
) {
    let mut hints = |hints: &mut Vec<crate::ValidationHint>| {
        for hint in hints {
            if let Some(value) = &mut hint.value {
                normalize_ref(value, names);
            }
            for suggestion in &mut hint.suggestions {
                for term in suggestion.changes.refs_mut() {
                    normalize_ref(term, names);
                }
            }
        }
    };
    hints(&mut form.validation);
    for field in form.groups.iter_mut().flat_map(|group| &mut group.fields) {
        hints(&mut field.validation);
    }
    for nested in form
        .groups
        .iter_mut()
        .flat_map(|group| &mut group.fields)
        .flat_map(|field| &mut field.values)
        .flat_map(|value| value.sub_forms_mut())
    {
        normalize_validation(nested, names);
    }
}

fn normalize_form(
    form: &mut FormDescription,
    names: &mut std::collections::HashMap<String, String>,
) {
    normalize_ref(&mut form.focus, names);
    for c in &mut form.shapes {
        normalize_ref(&mut c.shape, names);
    }
    if let Some(s) = &mut form.shape {
        normalize_ref(s, names);
    }
    for g in &mut form.groups {
        if let Some(n) = &mut g.group {
            normalize_ref(n, names);
        }
        for f in &mut g.fields {
            if let Some(n) = &mut f.property_shape {
                normalize_ref(n, names);
            }
            normalize_constraints(&mut f.constraints, names);
            // sh:defaultValue may (degenerately) be a blank node — keep the
            // deterministic-label contract. sq-lsp7k.1.5
            if let Some(dv) = &mut f.default_value {
                normalize_ref(dv, names);
            }
            for v in &mut f.values {
                normalize_ref(&mut v.term, names);
                for sub in v.sub_forms_mut() {
                    normalize_form(sub, names);
                }
            }
            for v in f.computed.iter_mut().flat_map(|computed| &mut computed.values) {
                normalize_ref(&mut v.term, names);
            }
            if let Some(shape) = &mut f.annotation_shape {
                normalize_ref(shape, names);
            }
            for choice in f.instantiable.iter_mut().flat_map(|choices| &mut choices.classes) {
                normalize_ref(&mut choice.class, names);
            }
        }
    }
}

fn normalize_constraints(
    c: &mut crate::description::Constraints,
    names: &mut std::collections::HashMap<String, String>,
) {
    for r in &mut c.class {
        normalize_ref(r, names);
    }
    for r in &mut c.in_values {
        normalize_ref(r, names);
    }
    for r in [
        &mut c.min_inclusive,
        &mut c.max_inclusive,
        &mut c.min_exclusive,
        &mut c.max_exclusive,
        &mut c.root_class,
        &mut c.node_shape,
    ]
    .into_iter()
    .flatten()
    {
        normalize_ref(r, names);
    }
    for branch in &mut c.or {
        normalize_constraints(branch, names);
    }
}

pub(crate) fn normalize_ref(
    r: &mut TermRef,
    names: &mut std::collections::HashMap<String, String>,
) {
    r.map_blank_nodes(|label| {
        let next = names.len();
        names
            .entry(label.to_owned())
            .or_insert_with(|| format!("b{next}"))
            .clone()
    });
}

#[allow(clippy::too_many_arguments)] // internal recursion seam, not public API
fn derive_inner(
    data: &GraphView,
    shapes: &GraphView,
    model: &ShapesModel,
    focus: &Term,
    opts: &FormOptions,
    registry: &WidgetRegistry,
    depth: usize,
    visiting: &mut Visiting,
) -> FormDescription {
    let mut choices = applicable_while(data, shapes, model, focus, |choice| {
        let texts = choice.into_iter().flat_map(|c| [Some(&c.shape.value), c.label.as_ref()]);
        visiting.spend(0) && visiting.copy(texts.flatten().map(String::as_str))
    });
    visiting.spend(choices.len());
    // An explicit shape request joins the switcher (marked Explicit) and wins.
    let selected_idx: Option<usize> = match &opts.shape {
        Some(node) => {
            let idx = model.by_node(node);
            if idx.is_some() && !choices.iter().any(|c| term_ref_is(node, &c.shape)) {
                choices.insert(
                    0,
                    ShapeChoice {
                        shape: TermRef::from_term(node),
                        label: shape_label(shapes, node),
                        via: ShapeVia::Explicit,
                    },
                );
            }
            idx
        }
        None => choices
            .first()
            .and_then(|c| model.by_node(&term_of_ref(&c.shape))),
    };

    let mut declared_fields: Vec<(Option<Term>, FormField)> = Vec::new(); // (group node, field)
    let mut covered_predicates: HashSet<String> = HashSet::new();
    if let Some(idx) = selected_idx {
        let shape = &model.shapes[idx];
        for &child in &shape.property_children {
            let prop = &model.shapes[child];
            if prop.deactivated {
                continue; // sh:deactivated true suppresses the field
            }
            let Some(path) = &prop.path else { continue };
            if let Path::Predicate(p) = path {
                covered_predicates.insert(p.clone());
            }
            let group = shapes.object(&prop.node, &sh("group"));
            let Some(field) = build_field(
                data, shapes, model, focus, opts, registry, child, prop, path, depth, visiting,
            ) else {
                break;
            };
            declared_fields.push((group, field));
        }
    }

    // ---- group assembly: default group, declared sh:PropertyGroups, Other ----
    let mut groups: Vec<FormGroup> = Vec::new();
    let mut default_fields: Vec<FormField> = Vec::new();
    let mut declared_groups: Vec<(Term, FormGroup)> = Vec::new();
    for (group_node, field) in declared_fields {
        match group_node {
            None => default_fields.push(field),
            Some(node) => {
                if let Some((_, g)) = declared_groups.iter_mut().find(|(n, _)| *n == node) {
                    g.fields.push(field);
                } else {
                    let label = shape_label(shapes, &node);
                    visiting.copy(label.as_deref().into_iter().chain(texts(&node)));
                    declared_groups.push((
                        node.clone(),
                        FormGroup {
                            kind: GroupKind::Declared,
                            group: Some(TermRef::from_term(&node)),
                            label,
                            order: order_of(shapes, &node),
                            fields: vec![field],
                        },
                    ));
                }
            }
        }
    }
    sort_fields(&mut default_fields);
    for (_, g) in &mut declared_groups {
        sort_fields(&mut g.fields);
    }
    // Groups sort by sh:order (fractional decimals; unordered last), then label.
    sort_by(&mut declared_groups, |(_, a), (_, b)| {
        order_key(a.order)
            .total_cmp(&order_key(b.order))
            .then_with(|| a.label.cmp(&b.label))
    });
    if !default_fields.is_empty() {
        groups.push(FormGroup {
            kind: GroupKind::Default,
            group: None,
            label: None,
            order: None,
            fields: default_fields,
        });
    }
    groups.extend(declared_groups.into_iter().map(|(_, g)| g));

    // ---- the implicit read-only "Other properties" group (off-shape triples) ----
    let mut other_fields =
        other_fields(data, shapes, focus, registry, &covered_predicates, visiting);
    for field in &mut other_fields {
        // Always one predicate, in angle brackets.
        let path = Path::Predicate(field.path[1..field.path.len() - 1].to_string());
        annotate(
            data, shapes, model, focus, opts, registry, &path, depth, visiting, field,
        );
    }
    if !other_fields.is_empty() {
        groups.push(FormGroup {
            kind: GroupKind::Other,
            group: None,
            label: Some("Other properties".to_string()),
            order: None,
            fields: other_fields,
        });
    }

    FormDescription {
        focus: TermRef::from_term(focus),
        label: None,
        mode: opts.mode,
        role: opts.role.clone(),
        shape: selected_idx.map(|i| TermRef::from_term(&model.shapes[i].node)),
        shapes: choices,
        groups,
        validation: Vec::new(),
        sub_forms_cut: false,
    }
}

/// The field of `prop`, or `None` once derivation has stopped.
#[allow(clippy::too_many_arguments)] // internal seam: one call site in derive_inner
fn build_field(
    data: &GraphView,
    shapes: &GraphView,
    model: &ShapesModel,
    focus: &Term,
    opts: &FormOptions,
    registry: &WidgetRegistry,
    prop_idx: usize,
    prop: &Shape,
    path: &Path,
    depth: usize,
    visiting: &mut Visiting,
) -> Option<FormField> {
    if !visiting.spend(1) {
        return None;
    }
    let constraints = constraints_of(shapes, model, prop, 2, visiting);
    let raw_values = path.values(data, focus);
    if !visiting.spend(raw_values.len()) || !visiting.copy(raw_values.iter().flat_map(texts)) {
        return None;
    }

    // ---- widget resolution: explicit dash:editor / dash:viewer beat scoring ----
    let sample = raw_values.first();
    let ctx = WidgetContext {
        value: sample,
        constraints: &constraints,
    };
    let editor_res = registry.resolve_editor(&ctx);
    let viewer_res = registry.resolve_viewer(&ctx);
    let explicit_editor = iri_object(shapes, &prop.node, &dash("editor"));
    let explicit_viewer = iri_object(shapes, &prop.node, &dash("viewer"));
    let explicit = explicit_editor.is_some() || explicit_viewer.is_some();
    let editor = match (&opts.mode, &explicit_editor) {
        (Mode::View, _) => None,
        (Mode::Edit, Some(e)) => Some(e.clone()),
        (Mode::Edit, None) => editor_res.selected.clone(),
    };
    let viewer = explicit_viewer.clone().or(viewer_res.selected.clone());
    let widget = WidgetChoice {
        editor,
        viewer,
        explicit,
        score: if explicit { None } else { editor_res.score.or(viewer_res.score) },
        editor_alternatives: match &opts.mode {
            Mode::View => Vec::new(),
            Mode::Edit => alternatives(&editor_res, &explicit_editor),
        },
        viewer_alternatives: alternatives(&viewer_res, &explicit_viewer),
    };

    // ---- values (+ nested sub-forms for sh:node / DetailsEditor recursion) ----
    let node_shape_idx = prop.components.iter().find_map(|c| match c {
        Component::Node(i) => Some(*i),
        _ => None,
    });
    let values: Vec<FormValue> = raw_values
        .iter()
        .map(|v| {
            let part = node_shape_idx
                .filter(|_| !matches!(v, Term::Literal(_)) && depth < opts.max_depth);
            let nested = match part.filter(|_| visiting.room()) {
                Some(nidx) if visiting.open.insert((Some(prop_idx), v.clone())) => {
                    visiting.sub_forms += 1;
                    let nested_opts = FormOptions {
                        shape: Some(model.shapes[nidx].node.clone()),
                        ..opts.clone()
                    };
                    let sub = derive_inner(
                        data,
                        shapes,
                        model,
                        v,
                        &nested_opts,
                        registry,
                        depth + 1,
                        visiting,
                    );
                    visiting.open.remove(&(Some(prop_idx), v.clone()));
                    Some(Box::new(sub))
                }
                _ => None,
            };
            FormValue {
                term: TermRef::from_term(v),
                nested,
                ..Default::default()
            }
        })
        .collect();

    // ---- dash presentation flags (additive; absent statements leave the ----
    // ---- description exactly as before). sq-lsp7k.1.5           ----
    let hidden = bool_object(shapes, &prop.node, &dash("hidden"));
    let read_only = match literal_object(shapes, &prop.node, &dash("readOnly")).as_deref() {
        Some("true" | "1") => true,
        Some("false" | "0") => false,
        _ => shapes.object(&prop.node, &sh("values")).is_some(),
    };
    let editable = opts.mode == Mode::Edit && !read_only;
    let default_value = shapes
        .object(&prop.node, &sh("defaultValue"))
        .map(|t| TermRef::from_term(&t));

    let label = field_label(shapes, prop, path);
    let reifiers = prop.components.iter().find_map(|c| match c {
        Component::ReifierShape { shape, required } => Some((*shape, *required)),
        _ => None,
    });
    let mut field = FormField {
        property_shape: Some(TermRef::from_term(&prop.node)),
        path: render_path(path),
        inverse: matches!(path, Path::Inverse(_)),
        label,
        description: literal_object(shapes, &prop.node, &sh("description")).or_else(|| {
            predicate_term(path).and_then(|p| literal_object(shapes, &p, RDFS_COMMENT))
        }),
        order: order_of(shapes, &prop.node),
        required: constraints.min_count.is_some_and(|c| c >= 1),
        multi: constraints.max_count != Some(1),
        // dash:readOnly true forces read-only even in edit mode.
        editable,
        hidden,
        composite: bool_object(shapes, &prop.node, &dash("composite")),
        default_value,
        role: iri_object(shapes, &prop.node, &dash("propertyRole")),
        widget,
        values,
        computed: None,
        annotation_shape: reifiers.map(|(shape, _)| TermRef::from_term(&model.shapes[shape].node)),
        annotation_required: reifiers.is_some_and(|(_, required)| required),
        instantiable: editable.then(|| instantiable(data, shapes, prop, visiting)).flatten(),
        constraints,
        validation: Vec::new(),
    };
    let texts = [
        field.property_shape.as_ref().map(|shape| &shape.value),
        Some(&field.path),
        Some(&field.label),
        field.description.as_ref(),
        field.default_value.as_ref().map(|value| &value.value),
        field.role.as_ref(),
        explicit_editor.as_ref(),
        explicit_viewer.as_ref(),
    ];
    if !visiting.copy(texts.into_iter().flatten().map(String::as_str)) {
        return None;
    }
    annotate(
        data,
        shapes,
        model,
        focus,
        opts,
        registry,
        path,
        depth,
        visiting,
        &mut field,
    );
    Some(field)
}

/// Attaches a form for each reifier of the triples that give `field` its values.
#[allow(clippy::too_many_arguments)] // internal recursion seam, not public API
fn annotate(
    data: &GraphView,
    shapes: &GraphView,
    model: &ShapesModel,
    focus: &Term,
    opts: &FormOptions,
    registry: &WidgetRegistry,
    path: &Path,
    depth: usize,
    visiting: &mut Visiting,
    field: &mut FormField,
) {
    if depth >= opts.max_depth {
        return;
    }
    // An annotation can only be written where its value can.
    let mode = match writable_predicate(field) {
        Some(_) => opts.mode,
        None => Mode::View,
    };
    let options = FormOptions {
        mode,
        shape: field.annotation_shape.as_ref().map(term_of_ref),
        ..opts.clone()
    };
    for value in &mut field.values {
        if !visiting.spend(0) {
            return;
        }
        let Ok(term) = value.term.to_term() else {
            continue;
        };
        let triple = match path {
            Path::Predicate(p) => [focus.clone(), iri(p), term],
            Path::Inverse(inner) => match &**inner {
                Path::Predicate(p) => [term, iri(p), focus.clone()],
                _ => return,
            },
            _ => return,
        };
        let Some(triple) = crate::terms::triple_from_terms(triple).map(Term::from) else {
            continue;
        };
        let mut reifiers = data.subjects(RDF_REIFIES, &triple);
        // Blank-node labels differ from parse to parse, so what a reifier says
        // orders it.
        sort_by_key(&mut reifiers, |reifier| {
            let mut said: Vec<String> = data
                .predicate_objects(reifier)
                .into_iter()
                .filter(|(_, object)| !matches!(object, Term::BlankNode(_)))
                .map(|(predicate, object)| format!("{predicate} {object}"))
                .collect();
            said.sort_unstable();
            let name = match reifier {
                Term::BlankNode(_) => None,
                named => Some(named.to_string()),
            };
            (name.is_none(), name, said)
        });
        for reifier in reifiers {
            let key = (None, reifier);
            if visiting.open.contains(&key) || !visiting.room() {
                continue;
            }
            visiting.sub_forms += 1;
            visiting.open.insert(key.clone());
            let mut form = derive_inner(
                data,
                shapes,
                model,
                &key.1,
                &options,
                registry,
                depth + 1,
                visiting,
            );
            visiting.open.remove(&key);
            hide_reified(&mut form, &TermRef::from_term(&triple));
            value.annotations.push(form);
        }
    }
}

/// Drops the `rdf:reifies` value that an annotation's place in the form shows.
/// Any other one stays: that reifier annotates several triples.
fn hide_reified(form: &mut FormDescription, triple: &TermRef) {
    let reifies = format!("<{RDF_REIFIES}>");
    for group in &mut form.groups {
        for field in &mut group.fields {
            if field.property_shape.is_none() && field.path == reifies {
                field.values.retain(|value| value.term != *triple);
            }
        }
        group
            .fields
            .retain(|field| field.path != reifies || !field.values.is_empty());
    }
    form.groups.retain(|group| !group.fields.is_empty());
}

const MAX_CLASSES: usize = 200;
/// Classes looked at per `sh:class`, so that a large ontology cannot stall a form.
const MAX_HIERARCHY: usize = 10_000;

/// The concrete classes that satisfy every `sh:class` of a property.
fn instantiable(
    data: &GraphView,
    shapes: &GraphView,
    prop: &Shape,
    visiting: &mut Visiting,
) -> Option<Instantiable> {
    let mut allowed: Option<Vec<Term>> = None;
    let mut cut = false;
    for component in &prop.components {
        let roots = match component {
            Component::Class(class) => std::slice::from_ref(class),
            Component::ClassIn(classes) => classes,
            _ => continue,
        };
        // Breadth first from the named classes, so a cut list has the general ones.
        let mut found: Vec<Term> = Vec::new();
        let mut seen: HashSet<Term> = HashSet::new();
        let mut queue: std::collections::VecDeque<Term> = roots.iter().cloned().collect();
        while let Some(class) = queue.pop_front() {
            if !seen.insert(class.clone()) {
                continue;
            }
            if !visiting.spend(0) {
                return None;
            }
            if seen.len() > MAX_HIERARCHY {
                cut = true;
                break;
            }
            // `sh:class` is checked against the class hierarchy of the data graph.
            let mut below = data.subjects(RDFS_SUBCLASS_OF, &class);
            sort_by_key(&mut below, Term::to_string);
            queue.extend(below);
            found.push(class);
        }
        allowed = Some(match allowed {
            None => found,
            Some(so_far) => so_far.into_iter().filter(|c| seen.contains(c)).collect(),
        });
    }
    let mut classes = allowed?;
    visiting.spend(classes.len().min(MAX_CLASSES));
    classes.retain(|class| {
        matches!(class, Term::NamedNode(_))
            && ![data, shapes]
                .into_iter()
                .any(|graph| bool_object(graph, class, &dash("abstract")))
    });
    Some(Instantiable {
        cut: cut || classes.len() > MAX_CLASSES,
        classes: classes
            .iter()
            .take(MAX_CLASSES)
            .map_while(|class| {
                let label = shape_label(shapes, class)
                    .or_else(|| literal_object(data, class, RDFS_LABEL));
                let copied = label.as_deref().into_iter().chain(texts(class));
                visiting.copy(copied).then(|| ClassChoice {
                    class: TermRef::from_term(class),
                    label,
                })
            })
            .collect(),
    })
}

/// The paths of the `dash:LabelRole` properties of a node shape, by `sh:order`.
pub(crate) fn label_paths<'m>(
    shapes: &GraphView,
    model: &'m ShapesModel,
    shape: &Shape,
) -> Vec<&'m Path> {
    let mut properties: Vec<(f64, &Path)> = shape
        .property_children
        .iter()
        .map(|&child| &model.shapes[child])
        .filter(|property| !property.deactivated)
        .filter(|property| {
            iri_object(shapes, &property.node, &dash("propertyRole"))
                .is_some_and(|role| role == dash("LabelRole"))
        })
        .filter_map(|property| {
            let order = order_key(order_of(shapes, &property.node));
            property.path.as_ref().map(|path| (order, path))
        })
        .collect();
    sort_by(&mut properties, |a, b| a.0.total_cmp(&b.0));
    properties.into_iter().map(|(_, path)| path).collect()
}

fn iri(text: &str) -> Term {
    oxrdf::NamedNode::new_unchecked(text).into()
}

/// Read-only fields for focus-node predicates no declared field covers.
fn other_fields(
    data: &GraphView,
    shapes: &GraphView,
    focus: &Term,
    registry: &WidgetRegistry,
    covered: &HashSet<String>,
    visiting: &mut Visiting,
) -> Vec<FormField> {
    if !visiting.spend(0) {
        return Vec::new(); // a field left out would show up here
    }
    let mut predicates: Vec<String> = Vec::new();
    let mut values_of: std::collections::HashMap<String, Vec<Term>> =
        std::collections::HashMap::new();
    for (p, o) in data.predicate_objects(focus) {
        let Term::NamedNode(p) = &p else { continue };
        let p = p.as_str().to_string();
        if covered.contains(&p) {
            continue;
        }
        if !values_of.contains_key(&p) {
            predicates.push(p.clone());
        }
        values_of.entry(p).or_default().push(o);
    }
    if !visiting.spend(values_of.values().map(Vec::len).sum())
        || !visiting.copy(values_of.values().flatten().flat_map(texts))
    {
        return Vec::new();
    }
    predicates.sort_unstable();
    predicates
        .into_iter()
        .map_while(|p| {
            let mut vals = values_of.remove(&p).unwrap_or_default();
            sort_by_key(&mut vals, Term::to_string);
            let constraints = Constraints::default();
            let ctx = WidgetContext {
                value: vals.first(),
                constraints: &constraints,
            };
            let viewer_res = registry.resolve_viewer(&ctx);
            let pred_term = Term::from(oxrdf::NamedNode::new_unchecked(p.clone()));
            let label = if p == RDF_TYPE {
                "Type".to_string()
            } else {
                literal_object(shapes, &pred_term, RDFS_LABEL)
                    .unwrap_or_else(|| local_name(&p).to_string())
            };
            if !visiting.copy([p.as_str(), &label]) {
                return None;
            }
            Some(FormField {
                property_shape: None,
                path: format!("<{p}>"),
                inverse: false,
                label,
                description: None,
                order: None,
                required: false,
                multi: true,
                editable: false, // off-shape triples are ALWAYS read-only
                hidden: false,      // presentation flags live on property shapes
                composite: false,
                default_value: None, // sq-lsp7k.1.5
                role: None,
                computed: None,
                annotation_shape: None,
                annotation_required: false,
                instantiable: None,
                widget: WidgetChoice {
                    editor: None,
                    viewer: viewer_res.selected.clone(),
                    explicit: false,
                    score: viewer_res.score,
                    editor_alternatives: Vec::new(),
                    viewer_alternatives: alternatives(&viewer_res, &None),
                },
                values: vals
                    .iter()
                    .map(|v| FormValue {
                        term: TermRef::from_term(v),
                        ..Default::default()
                    })
                    .collect(),
                constraints,
                validation: Vec::new(),
            })
        })
        .collect()
}

/// Flattens a property shape's components into renderer-facing [`Constraints`].
/// `or_depth` bounds `sh:or` recursion (branches referencing further unions).
fn constraints_of(
    shapes: &GraphView,
    model: &ShapesModel,
    prop: &Shape,
    or_depth: usize,
    visiting: &mut Visiting,
) -> Constraints {
    let mut c = Constraints::default();
    for comp in &prop.components {
        let terms = match comp {
            Component::ClassIn(ts) | Component::In(ts) => ts.len(),
            Component::Datatype(iris) | Component::NodeKind(iris) => iris.len(),
            Component::LanguageIn(tags) => tags.len(),
            Component::Or(branches) if or_depth > 0 => branches.len(),
            _ => 1,
        };
        let copied = match comp {
            Component::ClassIn(ts) | Component::In(ts) => visiting.copy(ts.iter().flat_map(texts)),
            Component::Datatype(texts)
            | Component::NodeKind(texts)
            | Component::LanguageIn(texts) => visiting.copy(texts.iter().map(String::as_str)),
            Component::Class(t)
            | Component::RootClass(t)
            | Component::MinInclusive(t)
            | Component::MaxInclusive(t)
            | Component::MinExclusive(t)
            | Component::MaxExclusive(t) => visiting.copy(texts(t)),
            Component::Pattern { source, .. } => visiting.copy([source.as_str()]),
            Component::Node(i) => visiting.copy(texts(&model.shapes[*i].node)),
            _ => true,
        };
        if !copied || !visiting.spend(terms) {
            break;
        }
        match comp {
            Component::Class(t) => c.class.push(TermRef::from_term(t)),
            Component::ClassIn(ts) => c.class.extend(ts.iter().map(TermRef::from_term)),
            Component::Datatype(dts) => c.datatype.extend(dts.iter().cloned()),
            Component::NodeKind(ks) => c.node_kind.extend(ks.iter().cloned()),
            Component::MinCount(n) => c.min_count = Some(*n),
            Component::MaxCount(n) => c.max_count = Some(*n),
            Component::MinInclusive(t) => c.min_inclusive = Some(TermRef::from_term(t)),
            Component::MaxInclusive(t) => c.max_inclusive = Some(TermRef::from_term(t)),
            Component::MinExclusive(t) => c.min_exclusive = Some(TermRef::from_term(t)),
            Component::MaxExclusive(t) => c.max_exclusive = Some(TermRef::from_term(t)),
            Component::MinLength(n) => c.min_length = Some(*n),
            Component::MaxLength(n) => c.max_length = Some(*n),
            Component::Pattern { source, flags } => {
                c.pattern = Some(source.clone());
                c.pattern_flags = flags.clone();
            }
            Component::LanguageIn(ls) => c.language_in.extend(ls.iter().cloned()),
            Component::UniqueLang => c.unique_lang = true,
            Component::SingleLine => c.single_line = Some(true),
            Component::RootClass(t) => c.root_class = Some(TermRef::from_term(t)),
            Component::In(ts) => c.in_values.extend(ts.iter().map(TermRef::from_term)),
            Component::Node(i) => {
                c.node_shape = Some(TermRef::from_term(&model.shapes[*i].node));
            }
            Component::Or(branches) if or_depth > 0 => {
                for &b in branches {
                    let branch = &model.shapes[b];
                    c.or.push(constraints_of(shapes, model, branch, or_depth - 1, visiting));
                    if visiting.stopped.is_some() {
                        break;
                    }
                }
            }
            _ => {} // validation-only components carry no form semantics (F3)
        }
    }
    // dash:singleLine on the property shape (sh:singleLine already mapped above).
    if let Some(v) = literal_object(shapes, &prop.node, &dash("singleLine")) {
        c.single_line = Some(matches!(v.as_str(), "true" | "1"));
    }
    // dash:rootClass (the SHACL 1.2 sh:rootClass component already mapped above).
    if c.root_class.is_none() {
        if let Some(t) = shapes.object(&prop.node, &dash("rootClass")) {
            c.root_class = Some(TermRef::from_term(&t));
        }
    }
    c
}

// ---- small lookups ----------------------------------------------------------

fn alternatives(res: &crate::widgets::Resolution, explicit: &Option<String>) -> Vec<String> {
    match explicit {
        // Under an explicit declaration the auto-selected widget itself becomes
        // an alternative (unless it IS the declared one).
        Some(e) => res
            .selected
            .iter()
            .chain(res.alternatives.iter())
            .filter(|iri| *iri != e)
            .cloned()
            .collect(),
        None => res.alternatives.clone(),
    }
}

/// `sh:name` (smallest by language-then-value for determinism), else
/// `rdfs:label` of the shape/group node.
fn shape_label(shapes: &GraphView, node: &Term) -> Option<String> {
    pick_literal(shapes.objects(node, &sh("name")))
        .or_else(|| pick_literal(shapes.objects(node, RDFS_LABEL)))
}

fn field_label(shapes: &GraphView, prop: &Shape, path: &Path) -> String {
    if let Some(l) = shape_label(shapes, &prop.node) {
        return l;
    }
    if let Some(p) = predicate_term(path) {
        if let Some(l) = pick_literal(shapes.objects(&p, RDFS_LABEL)) {
            return l;
        }
        if let Term::NamedNode(n) = &p {
            return local_name(n.as_str()).to_string();
        }
    }
    render_path(path)
}

/// Canonical field/result key for a parsed SHACL property path.
pub(crate) fn render_path(path: &Path) -> String {
    path.to_sparql_property_path()
        .unwrap_or_else(|| path.to_turtle())
}

/// The predicate the label/comment lookups key on: `<p>` or `^<p>`.
fn predicate_term(path: &Path) -> Option<Term> {
    match path {
        Path::Predicate(p) => Some(Term::from(oxrdf::NamedNode::new_unchecked(p.clone()))),
        Path::Inverse(inner) => predicate_term(inner),
        _ => None,
    }
}

/// Deterministic literal pick: no-language first, then by tag, then by value.
pub(crate) fn pick_literal(terms: Vec<Term>) -> Option<String> {
    let lits: Vec<(bool, String, String)> = terms
        .into_iter()
        .filter_map(|t| match t {
            Term::Literal(l) => Some((
                l.language().is_some(),
                l.language().unwrap_or_default().to_string(),
                l.value().to_string(),
            )),
            _ => None,
        })
        .collect();
    lits.into_iter().min().map(|(_, _, v)| v)
}

pub(crate) fn literal_object(g: &GraphView, node: &Term, pred: &str) -> Option<String> {
    pick_literal(g.objects(node, pred))
}

/// Both lexical forms of the boolean true count.
pub(crate) fn bool_object(g: &GraphView, node: &Term, pred: &str) -> bool {
    matches!(literal_object(g, node, pred).as_deref(), Some("true" | "1"))
}

fn iri_object(g: &GraphView, node: &Term, pred: &str) -> Option<String> {
    g.objects(node, pred).into_iter().find_map(|t| match t {
        Term::NamedNode(n) => Some(n.as_str().to_string()),
        _ => None,
    })
}

/// `sh:order` as an f64 (xsd:decimal / xsd:integer lexical forms).
fn order_of(g: &GraphView, node: &Term) -> Option<f64> {
    literal_object(g, node, &sh("order")).and_then(|v| v.parse::<f64>().ok())
}

fn order_key(o: Option<f64>) -> f64 {
    o.unwrap_or(f64::INFINITY)
}

fn sort_fields(fields: &mut Vec<FormField>) {
    sort_by(fields, |a, b| {
        order_key(a.order)
            .total_cmp(&order_key(b.order))
            .then_with(|| a.label.cmp(&b.label))
            .then_with(|| a.path.cmp(&b.path))
    });
}

/// What follows the last `#` or `/`, or the whole IRI when it ends in one.
pub(crate) fn local_name(iri: &str) -> &str {
    let name = iri.rsplit(['#', '/']).next();
    name.filter(|name| !name.is_empty()).unwrap_or(iri)
}

fn term_of_ref(r: &TermRef) -> Term {
    match r.kind.as_str() {
        "iri" => Term::from(oxrdf::NamedNode::new_unchecked(r.value.clone())),
        _ => Term::from(oxrdf::BlankNode::new_unchecked(r.value.clone())),
    }
}

fn term_ref_is(t: &Term, r: &TermRef) -> bool {
    TermRef::from_term(t) == *r
}

/// The predicate an edit of this field writes, or `None` when it is read-only,
/// inverse or has a complex path.
pub(crate) fn writable_predicate(field: &FormField) -> Option<&str> {
    (field.editable && !field.inverse)
        .then(|| bare_predicate(&field.path))
        .flatten()
}

/// The IRI of a path that is a single `<...>` token, or `None` for a complex
/// path. Whether that IRI is valid is checked separately.
pub(crate) fn bare_predicate(path: &str) -> Option<&str> {
    let iri = path.strip_prefix('<')?.strip_suffix('>')?;
    (!iri.is_empty() && !iri.contains(['<', '>'])).then_some(iri)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sparq_core::Graph;

    /// Derived without a budget, so that only the size can stop it.
    fn derive_a(data: &str, shapes: &str) -> (FormDescription, Option<String>) {
        let graph = |ttl: &str| {
            let prefixes = "@prefix sh: <http://www.w3.org/ns/shacl#> . @prefix ex: <http://example.org/> .
                @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> . ";
            Graph::load_str(&format!("{prefixes}{ttl}"), "turtle").unwrap()
        };
        let (data, shapes) = (graph(data), graph(shapes));
        derive(
            &GraphView::new(&data),
            &GraphView::new(&shapes),
            &ShapesModel::parse(&shapes),
            &iri("http://example.org/a"),
            &FormOptions::default(),
            &WidgetRegistry::dash(),
        )
    }

    #[test]
    fn only_one_iri_in_brackets_is_a_bare_predicate() {
        assert_eq!(bare_predicate("<urn:p>"), Some("urn:p"));
        for path in ["<>", "<urn:p>/<urn:q>", "^<urn:p>", "(<urn:p>)*", "urn:p"] {
            assert_eq!(bare_predicate(path), None, "{path}");
        }
    }

    /// Every kind of text that a form copies from its graphs more than once.
    #[test]
    fn a_form_that_copies_a_long_text_very_often_is_cut_and_says_so() {
        let long = "x".repeat(160_000);
        let fields = |property: &str, extra: &str, fields: usize| {
            let property = property.replace("LONG", &long);
            let extra = extra.replace("LONG", &long);
            let shapes = (0..fields).map(|_| format!("ex:S sh:property [ sh:path ex:p{property} ] . "));
            let shapes = shapes.collect::<String>();
            // With a long value only where nothing else is long, each text has to be counted.
            let value = if property.is_empty() { &long } else { "x" };
            let data = format!("ex:a a ex:C ; ex:p '{value}' . ");
            derive_a(&data, &format!("ex:S sh:targetNode ex:a . {shapes}{extra}"))
        };
        for (property, extra) in [
            ("", ""),
            (" ; sh:in ex:l", "ex:l rdf:first 'LONG' ; rdf:rest () . "),
            (
                " ; sh:languageIn ex:l",
                "ex:l rdf:first 'LONG' ; rdf:rest () . ",
            ),
            (" ; sh:datatype <urn:LONG>", ""),
            (" ; sh:pattern 'LONG'", ""),
            (" ; sh:minInclusive 'LONG'", ""),
            (" ; sh:name 'LONG'", ""),
            (" ; sh:description 'LONG'", ""),
            (" ; sh:defaultValue 'LONG'", ""),
            (" ; sh:class ex:C", "ex:C sh:name 'LONG' . "),
            (" ; sh:class <urn:LONG>", ""),
            (" ; sh:node <urn:LONG>", ""),
        ] {
            let (_, stopped) = fields(property, extra, 5);
            assert_eq!(stopped, None, "{property}");
            let (_, stopped) = fields(property, extra, 80);
            assert!(
                stopped.is_some_and(|why| why.contains("text")),
                "{property}"
            );
        }
        // Node shapes, groups and other predicates that have the same label.
        let labels = |n: usize, item: &str, data: &str| {
            let repeat = |item: &str| (0..n).map(|i| item.replace("ID", &i.to_string())).collect::<String>();
            derive_a(&repeat(data), &repeat(item).replace("LONG", &long))
        };
        for (item, data) in [
            ("ex:SID sh:targetNode ex:a ; sh:name 'LONG' . ", ""),
            ("ex:S sh:targetNode ex:a ; sh:property [ sh:path ex:pID ; sh:group ex:gID ] . ex:gID sh:name 'LONG' . ", ""),
            ("ex:pID <http://www.w3.org/2000/01/rdf-schema#label> 'LONG' . ", "ex:a ex:pID 1 . "),
        ] {
            assert_eq!(labels(5, item, data).1, None, "{item}");
            assert!(labels(80, item, data).1.unwrap().contains("text"), "{item}");
        }
    }

    /// Fields of one path repeat its values, and shapes that share a list its members.
    #[test]
    fn a_form_far_larger_than_its_graphs_is_cut_and_says_so() {
        let repeat = |n: usize, item: &dyn Fn(usize) -> String| (0..n).map(item).collect::<String>();
        let fields = |fields: usize, values: usize| {
            let values = repeat(values, &|i| format!("ex:a ex:p {i} . "));
            let shapes = repeat(fields, &|_| "ex:S sh:property [ sh:path ex:p ] . ".into());
            derive_a(&values, &format!("ex:S sh:targetNode ex:a . {shapes}"))
        };
        let list = |length: usize, item: &str| {
            repeat(length, &|i| {
                let rest = if i + 1 == length {
                    "()".into()
                } else {
                    format!("ex:l{}", i + 1)
                };
                let item = item.replace("ID", &i.to_string());
                format!("ex:l{i} rdf:first {item} ; rdf:rest {rest} . ")
            })
        };
        let members = |component: &str, item: &str, fields: usize, length: usize| {
            let shapes = repeat(fields, &|_| {
                format!("ex:S sh:property [ sh:path ex:p ; {component} ex:l0 ] . ")
            });
            let list = list(length, item);
            derive_a(
                "ex:a ex:p 1 .",
                &format!("ex:S sh:targetNode ex:a . {shapes}{list}"),
            )
        };
        let union = |outer: usize, inner: usize| {
            let members = repeat(outer, &|i| format!("ex:b{i} "));
            let branches = repeat(outer, &|i| format!("ex:b{i} sh:or ex:l0 . "));
            let list = list(inner, "ex:cID");
            let shape = "ex:S sh:targetNode ex:a ; sh:property [ sh:path ex:p ; sh:or";
            derive_a("ex:a ex:p 1 .", &format!("{shape} ({members}) ] . {branches}{list}"))
        };
        for (form, stopped) in [fields(20, 100), union(20, 100)] {
            assert_eq!(stopped, None);
            assert!(!form.groups.is_empty());
        }
        for (component, item) in [("sh:in", "ID"), ("sh:languageIn", "'x-ID'")] {
            assert_eq!(members(component, item, 20, 100).1, None, "{component}");
            let (_, stopped) = members(component, item, 300, 500);
            assert!(
                stopped.is_some_and(|why| why.contains("parts")),
                "{component}"
            );
        }
        for (form, stopped) in [fields(300, 500), union(300, 400)] {
            assert!(stopped.unwrap().contains("parts"));
            // What is left out must not turn up as a value that no shape describes.
            assert!(form.groups.iter().all(|group| group.kind != GroupKind::Other));
        }
    }
}
