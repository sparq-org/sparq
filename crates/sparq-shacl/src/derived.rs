//! The values that `sh:values` and `sh:defaultValue` add to a property. A property shape adds
//! them for each of its focus nodes, whether or not a triple has them. The inference rules and
//! `shnex:pathValues` read them here.
use crate::model::{sh, Component, ShapesModel, Target};
use crate::report::SeverityPolicy;
use crate::view::GraphView;
use crate::Path;
use oxrdf::Term;
use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::RefCell;
use std::sync::{Arc, Mutex};

/// Which nodes a shape checks against another one, for each of its focus nodes.
#[derive(Clone, Copy, PartialEq)]
enum Nodes {
    /// The focus node, as `sh:condition` does.
    Focus,
    /// The value nodes. Those of a node shape are the focus node.
    Values,
    /// The members of the value nodes, as `sh:memberShape` does.
    Members,
}

#[derive(Clone, Copy)]
struct Link {
    parent: usize,
    child: usize,
    /// The index of the constraint in the parent.
    constraint: Option<usize>,
    nodes: Nodes,
}

/// The property shapes that derive values, and the ways to them.
#[derive(Default)]
pub(crate) struct Derivations {
    /// The property shapes that derive values, by the IRI that is their path.
    pub(crate) by_predicate: FxHashMap<String, Vec<usize>>,
    /// The links to each shape. Empty if no shape derives values.
    links: Vec<Vec<Link>>,
}

impl Derivations {
    pub(crate) fn of(model: &ShapesModel) -> Self {
        let mut all = Self::default();
        for (sid, shape) in model.shapes.iter().enumerate() {
            if let Some(Path::Predicate(p)) = &shape.path {
                if crate::eval::has_value_overrides(shape) {
                    all.by_predicate.entry(p.clone()).or_default().push(sid);
                }
            }
        }
        if all.by_predicate.is_empty() {
            return all;
        }
        all.links = vec![Vec::new(); model.shapes.len()];
        for (parent, shape) in model.shapes.iter().enumerate() {
            if shape.deactivated {
                continue;
            }
            let mut add = |child: usize, constraint, nodes| {
                all.links[child].push(Link {
                    parent,
                    child,
                    constraint,
                    nodes,
                });
            };
            for &condition in &shape.conditions {
                add(condition, None, Nodes::Focus);
            }
            for (i, component) in shape.components.iter().enumerate() {
                if shape.component_meta.get(i).is_some_and(|m| m.deactivated) {
                    continue;
                }
                match component {
                    Component::Property(child)
                    | Component::Node(child)
                    | Component::Not(child)
                    | Component::SomeValue(child)
                    | Component::Qualified { shape: child, .. } => {
                        add(*child, Some(i), Nodes::Values);
                    }
                    Component::And(children)
                    | Component::Or(children)
                    | Component::Xone(children) => {
                        for &child in children {
                            add(child, Some(i), Nodes::Values);
                        }
                    }
                    Component::MemberShape(child) => add(*child, Some(i), Nodes::Members),
                    _ => {}
                }
            }
        }
        all
    }
}

/// What a validation has derived so far. Its graphs don't change, so their addresses are the key.
#[derive(Default)]
pub(crate) struct Memo(Mutex<FxHashMap<[usize; 2], Found>>);

#[derive(Default)]
struct Found {
    foci: FxHashMap<usize, Arc<FxHashSet<Term>>>,
    /// The values of a path, by the first property shape that derives some and the start.
    values: FxHashMap<(usize, Term), Vec<Term>>,
}

/// What the memo has or gets. A thread that is at work on one of these doesn't start it again.
#[derive(Clone, PartialEq)]
enum Question {
    Foci(usize),
    Values(usize, Term),
}

thread_local! {
    static OPEN: RefCell<Vec<Question>> = const { RefCell::new(Vec::new()) };
}

fn once<T>(question: Question, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    struct Close;
    impl Drop for Close {
        fn drop(&mut self) {
            OPEN.with(|open| open.borrow_mut().pop());
        }
    }
    if OPEN.with(|open| open.borrow().contains(&question)) {
        return Err("A derived value depends on itself".into());
    }
    OPEN.with(|open| open.borrow_mut().push(question));
    let _close = Close;
    f()
}

/// The data graph and the shapes that derive values from it.
#[derive(Clone, Copy)]
pub(crate) struct Derived<'a> {
    pub(crate) view: &'a GraphView<'a>,
    pub(crate) model: &'a ShapesModel,
    pub(crate) severity: SeverityPolicy,
}

impl Derived<'_> {
    /// The nodes at the end of `path` from `start`, with those that property shapes derive.
    pub(crate) fn path_values(&self, path: &Path, start: &Term) -> Result<Vec<Term>, String> {
        let asserted = crate::view::dedup(path.values(self.view, start));
        let Path::Predicate(predicate) = path else {
            return Ok(asserted);
        };
        let Some(shapes) = self.model.derivations.by_predicate.get(predicate) else {
            return Ok(asserted);
        };
        let key = (shapes[0], start.clone());
        if let Some(values) = self.memo(|found| found.values.get(&key).cloned()) {
            return Ok(values);
        }
        let values = once(Question::Values(key.0, key.1.clone()), || {
            crate::functions::check_failures(|| {
                let mut of_start = Vec::new();
                for &sid in shapes {
                    if self.is_focus(sid, start)? {
                        of_start.push(sid);
                    }
                }
                let mut values = asserted;
                for &sid in &of_start {
                    values.extend(self.computed(sid, start));
                }
                if values.is_empty() {
                    for &sid in &of_start {
                        values.extend(self.default(sid, start));
                    }
                }
                Ok(crate::view::dedup(values))
            })?
        })?;
        self.memo(|found| Some(found.values.insert(key, values.clone())));
        Ok(values)
    }

    /// The values that the property shape `sid` adds to `values`, those at the end of its path.
    /// A failure is recorded.
    pub(crate) fn added(&self, sid: usize, focus: &Term, values: &[Term]) -> Vec<Term> {
        let added = self.computed(sid, focus);
        if values.is_empty() && added.is_empty() {
            return self.default(sid, focus);
        }
        added
    }

    fn computed(&self, sid: usize, focus: &Term) -> Vec<Term> {
        let shape = &self.model.shapes[sid];
        self.nodes(&shape.value_constant, shape.value_expr, focus)
    }

    fn default(&self, sid: usize, focus: &Term) -> Vec<Term> {
        let shape = &self.model.shapes[sid];
        self.nodes(&shape.default_constant, shape.default_expr, focus)
    }

    fn nodes(&self, constant: &Option<Term>, expr: Option<usize>, focus: &Term) -> Vec<Term> {
        let mut nodes: Vec<_> = constant.iter().cloned().collect();
        if let Some(idx) = expr {
            nodes.extend(self.eval(idx, focus));
        }
        nodes
    }

    fn eval(&self, idx: usize, focus: &Term) -> Vec<Term> {
        self.model.computed[idx].eval(self.view, self.model, focus, self.severity)
    }

    /// Whether the shape `sid` is not deactivated for `focus`.
    pub(crate) fn is_active(&self, sid: usize, focus: &Term) -> bool {
        let shape = &self.model.shapes[sid];
        let off = |idx| crate::eval::is_deactivating(&self.eval(idx, focus));
        !shape.deactivated && !shape.deactivated_expr.is_some_and(off)
    }

    /// The same for a constraint of the shape.
    fn is_used(&self, link: Link, focus: &Term) -> bool {
        let meta = |i: usize| self.model.shapes[link.parent].component_meta.get(i);
        let Some(meta) = link.constraint.and_then(meta) else {
            return true;
        };
        let mut by = self.model.deactivations(&meta.deactivated_by);
        !by.any(|idx| crate::eval::is_deactivating(&self.eval(idx, focus)))
    }

    pub(crate) fn target_nodes(&self, sid: usize) -> Vec<Term> {
        let node = &self.model.shapes[sid].node;
        crate::view::dedup(
            crate::rules::focus_nodes(self.view, self.model, sid, self.severity)
                .into_iter()
                .chain(self.view.subjects(&sh("shape"), node)),
        )
    }

    /// Whether `node` is a focus node of the shape `sid`.
    fn is_focus(&self, sid: usize, node: &Term) -> Result<bool, String> {
        // Most property shapes belong to a node shape with a class. To look at `node` alone is
        // then enough. Other shapes need all focus nodes.
        let mut all_needed = false;
        let mut seen = FxHashSet::default();
        let mut todo = vec![sid];
        while let Some(id) = todo.pop() {
            if !seen.insert(id) || !self.is_active(id, node) {
                continue;
            }
            let shape = &self.model.shapes[id];
            if self.view.contains(node, &sh("shape"), &shape.node) {
                return Ok(true);
            }
            for target in &shape.targets {
                let found = match target {
                    Target::Node(n) => n == node,
                    Target::Class(c) | Target::ImplicitClass(c) => {
                        self.view.is_instance_of(node, c)
                    }
                    Target::SubjectsOf(p) => self.view.object(node, p).is_some(),
                    Target::ObjectsOf(p) => !self.view.subjects(p, node).is_empty(),
                    Target::Sparql(_) | Target::Where(_) => {
                        all_needed = true;
                        false
                    }
                };
                if found {
                    return Ok(true);
                }
            }
            for &link in &self.model.derivations.links[id] {
                let of_focus = self.model.shapes[link.parent].path.is_none();
                if link.nodes == Nodes::Focus || link.nodes == Nodes::Values && of_focus {
                    if self.is_used(link, node) {
                        todo.push(link.parent);
                    }
                } else {
                    all_needed = true;
                }
            }
        }
        Ok(all_needed && self.foci(sid)?.contains(node))
    }

    /// The focus nodes of the shape `sid`: its targets, and the nodes that other shapes check
    /// against it, starting from their own focus nodes.
    pub(crate) fn foci(&self, sid: usize) -> Result<Arc<FxHashSet<Term>>, String> {
        if let Some(foci) = self.memo(|found| found.foci.get(&sid).cloned()) {
            return Ok(foci);
        }
        let foci = Arc::new(once(Question::Foci(sid), || self.find_foci(sid))?);
        self.memo(|found| found.foci.insert(sid, foci.clone()));
        Ok(foci)
    }

    fn find_foci(&self, sid: usize) -> Result<FxHashSet<Term>, String> {
        // The links between the shapes that lead to this one, by the parent.
        let mut children: FxHashMap<usize, Vec<Link>> = FxHashMap::default();
        let mut shapes = vec![sid];
        children.insert(sid, Vec::new());
        while let Some(id) = shapes.pop() {
            for &link in &self.model.derivations.links[id] {
                let links = children.entry(link.parent).or_insert_with(|| {
                    shapes.push(link.parent);
                    Vec::new()
                });
                links.push(link);
            }
        }
        let limits = crate::functions::limits();
        let mut foci = FxHashSet::default();
        let mut seen = FxHashSet::default();
        let mut todo = Vec::new();
        for &id in children.keys() {
            todo.extend(self.target_nodes(id).into_iter().map(|node| (id, node)));
        }
        while let Some((id, node)) = todo.pop() {
            if limits.stopped(seen.len()) {
                return Err("Rule evaluation stopped".into());
            }
            if !seen.insert((id, node.clone())) || !self.is_active(id, &node) {
                continue;
            }
            if id == sid {
                foci.insert(node.clone());
            }
            let mut values = None;
            for &link in &children[&id] {
                if !self.is_used(link, &node) {
                    continue;
                }
                if link.nodes == Nodes::Focus {
                    todo.push((link.child, node.clone()));
                    continue;
                }
                let values = values.get_or_insert_with(|| self.value_nodes(id, &node));
                if link.nodes == Nodes::Members {
                    let members = values.iter().flat_map(|list| self.view.list(list));
                    todo.extend(members.map(|member| (link.child, member)));
                } else {
                    todo.extend(values.iter().map(|value| (link.child, value.clone())));
                }
            }
        }
        Ok(foci)
    }

    fn value_nodes(&self, sid: usize, focus: &Term) -> Vec<Term> {
        let Some(path) = &self.model.shapes[sid].path else {
            return vec![focus.clone()];
        };
        let mut values = path.values(self.view, focus);
        values.extend(self.added(sid, focus, &values));
        values
    }

    fn memo<T>(&self, f: impl FnOnce(&mut Found) -> Option<T>) -> Option<T> {
        let key = [
            std::ptr::from_ref(self.view.graph()) as usize,
            std::ptr::from_ref(self.model) as usize,
        ];
        crate::functions::with_derived(|memo| f(memo.0.lock().unwrap().entry(key).or_default()))?
    }
}
