//! Original ASK holder. Its selection, visibility, placeholder encoding
//! and compact wire budget are part of the published profile.
use super::*;

// The credentials that `build` presents: those holding a fact of some
// solution, in wallet order. A fact held by several counts for the first.
fn contributors<'a>(
    plan: &Plan,
    selection: &[&'a Credential],
    rows: &[Row],
) -> Vec<&'a Credential> {
    let mut used = plan.origins(rows);
    selection
        .iter()
        .filter(|c| c.facts.iter().fold(false, |hit, f| used.remove(f) | hit))
        .copied()
        .collect()
}

pub(super) fn prove(
    request: &QueryRequest,
    plan: &Plan,
    credentials: &[Credential],
    holder: Holder<'_>,
) -> Result<Presentation> {
    let wallet: Vec<_> = credentials
        .iter()
        .filter(|c| c.profile == Profile::Ask)
        .collect();
    let rows = plan.wallet_rows(facts(&wallet), Selection::Strict)?;
    if rows.is_empty() {
        return Err(Error::ResultNotProvable);
    }
    let groups = conflicts(request, &contributors(plan, &wallet, &rows));
    if groups.is_empty() {
        return build(request, plan, wallet, rows, holder);
    }
    let choices = selection_count(groups.iter().map(Vec::len))?;
    let mut first_error = None;
    for choice in 0..choices {
        // The last group varies fastest.
        let mut left_out = Vec::new();
        let mut rest = choice;
        for group in groups.iter().rev() {
            let keep = rest % group.len();
            rest /= group.len();
            left_out.extend(
                group
                    .iter()
                    .enumerate()
                    .filter(|&(j, _)| j != keep)
                    .map(|(_, &c)| c),
            );
        }
        let selection: Vec<_> = wallet
            .iter()
            .copied()
            .filter(|&c| !left_out.iter().any(|&o| std::ptr::eq(o, c)))
            .collect();
        let outcome = plan
            .wallet_rows(facts(&selection), Selection::Strict)
            .and_then(|rows| {
                let mut seen = HashSet::new();
                let distinct = contributors(plan, &selection, &rows)
                    .iter()
                    .filter_map(|&c| issuer_iri(request, c))
                    .all(|issuer| seen.insert(issuer));
                if rows.is_empty() || !distinct {
                    return Ok(None);
                }
                build(request, plan, selection, rows, holder).map(Some)
            });
        match outcome {
            Ok(Some(presentation)) => return Ok(presentation),
            Ok(None) => (),
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    Err(first_error.unwrap_or(Error::ResultNotProvable))
}

fn build(
    request: &QueryRequest,
    plan: &Plan,
    credentials: Vec<&Credential>,
    rows: Vec<Row>,
    holder: Holder<'_>,
) -> Result<Presentation> {
    let result = plan.answer(&rows, None, request.max_result_size)?;
    let mut used = plan.origins(&rows);
    let mut visible = plan.original_visible(&rows);
    // Select credentials before adding mandatory statements. A shared root
    // fact still needs its own signed position in each contributing view.
    let mut selected = Vec::new();
    let mut issuers = HashSet::new();
    for credential in credentials {
        let mut filled: Vec<_> = credential
            .facts
            .iter()
            .map(|fact| used.remove(fact))
            .collect();
        if !filled.contains(&true) {
            continue;
        }
        check_view_count(selected.len() + 1)?;
        let issuer = request
            .trusted_issuers
            .iter()
            .position(|entry| entry.key == credential.issuer)
            .ok_or(Error::UntrustedIssuer)?;
        request.view_key(issuer, &mut issuers)?;
        for (show, fact) in filled.iter_mut().zip(&credential.facts) {
            *show |= rdf::required(fact);
            if *show {
                visible.insert(fact[1].clone());
                if rdf::show_object(fact) {
                    visible.insert(fact[2].clone());
                }
            }
        }
        selected.push((credential, issuer, filled));
    }
    let mut placeholders = HashMap::<Term, BlankNode>::new();
    let mut masks = HashMap::new();
    let mut view = vec![];
    let mut pending = vec![];
    let mut commitments = vec![];
    for (credential, issuer, filled) in selected {
        let statements: Vec<_> = credential
            .facts
            .iter()
            .zip(filled)
            .map(|(fact, show)| {
                show.then(|| {
                    fact.each_ref().map(|term| {
                        if visible.contains(term) {
                            term.clone()
                        } else {
                            Term::BlankNode(placeholders.entry(term.clone()).or_default().clone())
                        }
                    })
                })
            })
            .collect();
        let graph = View { issuer, statements };
        let (init, input) = credential.init(&graph, &mut masks)?;
        frame(&mut commitments, &input);
        pending.push(init);
        view.push(graph);
    }
    let mut claims = HashSet::new();
    let mut pending_ranges = vec![];
    for row in &rows {
        for (var, bounds) in plan.original_ranges() {
            let term = &row[var];
            let Some(node) = placeholders.get(term) else {
                continue;
            };
            if !claims.insert((node.clone(), var.clone())) {
                continue;
            }
            let Term::Literal(lit) = term else {
                return Err(Error::UnsupportedComparison);
            };
            let (_, x) = filters::number(lit).ok_or(Error::UnsupportedComparison)?;
            let key = RangeKey {
                scope: 0,
                node: node.clone(),
                variable: var.as_str().to_owned(),
            };
            let mut input = vec![];
            let init = range::init(*bounds, x, masks[node], &mut input)?;
            frame(&mut commitments, &input);
            pending_ranges.push((key, init));
        }
    }
    let presentation = assemble(request, view, result, pending, pending_ranges, commitments)?;
    if presentation.encode()?.len() > (holder.budget)(&presentation.result) {
        return Err(Error::Capacity);
    }
    verify(request, &presentation)?;
    Ok(presentation)
}
