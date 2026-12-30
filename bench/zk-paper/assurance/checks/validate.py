"""Closed grammar and plan-driven wiring checks. No Rust, templates or codegen inputs."""

import re

import tomllib
from common import WORK, digest, read, sha, snapshot

FIX = WORK / "fixtures"

PUBLIC = {
    "request_digest": "[u8;32]",
    "input_commitment": "[u8;32]",
    "signature_mode": "u8",
    "bounds": "[u32;3]",
    "parameters": None,
    "indices": None,
    "result": None,
}
POLICY = {
    "issuer_root": "Field",
    "issuer_depth": "u32",
    "holder_required": "bool",
    "holder_issuers_present": "bool",
    "holder_issuer_count": "u32",
    "holder_issuers": "[Field;4]",
    "status_required": "bool",
    "allow_missing_status": "bool",
    "snapshot_root": "Field",
    "snapshot_depth": "u32",
    "validity_required": "bool",
    "now": "u64",
    "freshness_required": "bool",
    "earliest_created": "u64",
}
BLOCKS = ("revealed_messages", "revealed_keys", "revealed_methods", "revealed_issuers")
DISCLOSURE = {"revealed_count": "u32", **{block: "[Field;1]" for block in BLOCKS}}
TOKEN = re.compile(r"//[^\n]*|[ \t\r\n]+|[A-Za-z_][A-Za-z_0-9]*|[0-9]+|::|[.,;:={}()<>\[\]]")
ID = re.compile(r"[A-Za-z_][A-Za-z_0-9]*")


class Reject(ValueError):
    pass


def require(test, reason):
    if not test:
        raise Reject(reason)


def eq(actual, expected, label):
    if actual != expected:
        raise Reject(f"{label} expected {expected!r}, got {actual!r}")


def lex(text):
    i = 0
    while i < len(text):
        match = TOKEN.match(text, i)
        require(match, f"unknown token at offset {i}")
        tok = match[0]
        if not tok.isspace() and not tok.startswith("//"):
            yield tok
        i = match.end()


def call(fn, *args, gen=()):
    return ("call", fn, tuple(gen), args)


def at(name, i):
    return ("index", name, i)


def struct(name, fields):
    return ("struct", name, tuple(fields.items()))


class Parser:
    def __init__(self, text):
        self.tokens = list(lex(text))
        self.i = 0

    def peek(self):
        return self.tokens[self.i] if self.i < len(self.tokens) else "<EOF>"

    def take(self, want=None):
        t = self.peek()
        require(t != "<EOF>", "unexpected end")
        if want is not None:
            eq(t, want, f"token {self.i}")
        self.i += 1
        return t

    def eat(self, t):
        if self.peek() != t:
            return False
        self.take()
        return True

    def ident(self):
        name = self.take()
        require(ID.fullmatch(name), f"identifier required at {self.i}")
        return name

    def number(self):
        t = self.take()
        require(re.fullmatch("0|[1-9][0-9]*", t), "expected decimal literal")
        return int(t)

    def many(self, parse, end):
        items = []
        if not self.eat(end):
            while True:
                items.append(parse())
                if self.eat(end):
                    break
                self.take(",")
        return items

    def ty(self):
        if self.eat("["):
            t = self.ty()
            self.take(";")
            n = self.number()
            self.take("]")
            return f"[{t};{n}]"
        name = self.ident()
        while self.eat("::"):
            name += "::" + self.ident()
        if self.eat("<"):
            name += "<" + ",".join(map(str, self.many(self.number, ">"))) + ">"
        return name

    def expr(self):
        if self.eat("("):
            family = self.number()
            self.take(",")
            column = self.number()
            self.take(",")
            reverse = self.take()
            require(reverse in ("true", "false"), "read operand order")
            self.take(")")
            return (family, column, reverse)
        if self.peek().isdecimal():
            return self.number()
        if self.eat("["):
            item = self.expr()
            if self.eat(";"):
                count = self.number()
                self.take("]")
                return ("repeat", item, count)
            items = [item]
            while self.eat(","):
                items.append(self.expr())
            self.take("]")
            return items
        name = self.ident()
        gen = []
        while self.eat("::"):
            if self.eat("<"):
                gen = self.many(self.number, ">")
                break
            name += "::" + self.ident()
        if self.eat("."):
            name += "." + self.ident()
        if self.eat("("):
            return call(name, *self.many(self.expr, ")"), gen=gen)
        require(not gen, "unexpected generic arguments")
        if self.eat("["):
            item = at(name, self.number())
            self.take("]")
            return item
        if self.eat("{"):

            def field():
                k = self.ident()
                return k, self.expr() if self.eat(":") else k

            return ("struct", name, tuple(self.many(field, "}")))
        return name

    def program(self):
        imports = []
        while self.eat("use"):
            prefix = self.ident()
            while self.eat("::"):
                if self.eat("{"):
                    imports.extend(prefix + "::" + x for x in self.many(self.ident, "}"))
                    break
                prefix += "::" + self.ident()
            else:
                imports.append(prefix)
            self.take(";")
        self.take("fn")
        self.take("main")
        self.take("(")
        fields = []
        while not self.eat(")"):
            name = self.ident()
            self.take(":")
            fields.append((name, self.eat("pub"), self.ty()))
            self.take(",")
        self.take("{")
        body = []
        while not self.eat("}"):
            lhs = None
            if self.eat("let"):
                if self.eat("("):
                    lhs = tuple(self.many(self.ident, ")"))
                else:
                    lhs = self.ident()
                    if self.eat(":"):
                        lhs = (lhs, self.ty())
                self.take("=")
            body.append((lhs, self.expr()))
            self.take(";")
        eq(self.peek(), "<EOF>", "trailing syntax")
        return imports, fields, body


def public_types(p):
    types = PUBLIC.copy()
    types["parameters"] = f"[TermCell;{len(p['parameters'])}]"
    types["indices"] = "[u32;1]"
    out = p["nodes"][p["result"]]
    types["result"] = "bool" if p["form"] == "Ask" else f"Table<{out['capacity']},{len(out['vars'])}>"
    if p["mode"] == "CanonicalEnvelope":
        types.update(result_digest="[u8;32]")
        types.update(POLICY, credential_quad_bounds="[u32;1]", **DISCLOSURE)
    return types


def table_of(nodes, i):
    """The node whose table this one shares."""
    kind, *args = nodes[i]["op"]
    if kind == "project" and nodes[i]["vars"] == nodes[args[0]]["vars"]:
        return table_of(nodes, args[0])
    return i


def obligations(p):
    # Interpret the plan over table identifiers and schema maps. Every statement
    # must discharge exactly one obligation, in dependency order.
    c, q, r = p["bounds"]
    auth = p["mode"] == "CanonicalEnvelope"
    require(auth or p["mode"] == "Operator", "generation mode")
    require(c == 1 and q in (4, 8) and r in (2, 4) and p["quad_bounds"] == [q], "bound profile")
    require(p["features"] == 0 and p["profile"] == "solid", "policy profile")
    require(p["form"] in ("Ask", "Select"), "result form")
    params = p["parameters"]
    require(params and all("term" in x for x in params), "term-only parameters")
    nodes = p["nodes"]
    eq(p["result"], len(nodes) - 1, "output node")
    d = q + int(auth)
    imports = [
        "core::table::TermCell",
        "core::table::Table",
        "core::ops_core",
        "core::ops_core_statement",
    ]
    # In this inventory the closed operator is a negated semijoin. It
    # combines checked predicates without emitting expression steps.
    if any(n["op"][0] == "filter" for n in nodes):
        imports.append("core::ops_core_expr")
    # `unbound()` is imported exactly when some scan slot is a variable.
    if any("v" in x for n in nodes if n["op"][0] == "scan" for x in n["op"][1]):
        imports.append("core::table::unbound")
    fields = [(name, True, ty) for name, ty in public_types(p).items()]

    def private(name, ty):
        fields.append((name, False, ty))

    if auth:
        private("credential_0", f"[core::ops_core_profile::QuadOpening;{q}]")
        private("credential_proof_0", f"core::ops_core_suite::BoundedCredentialProof<{q}>")
    else:
        private("credentials", f"[[[TermCell;4];{q}];1]")
    private("counts", "[u32;1]")
    private("credential_count", "u32")
    private("presentation_salt", "[u8;32]")
    if auth:
        private("holder_evidence", "[core::envelope::HolderEvidence;1]")
        private("envelope_0", f"core::ops_core_envelope::CredentialEvidence<{q}>")
    labels = []
    if p["form"] == "Select":
        width = max(1, len(nodes[p["result"]]["vars"]))
        private("labels", f"[[u32;{width}];{r}]")
        labels.append("labels")
    checks = []

    def check(fn, *args, lhs=None, gen=()):
        checks.append((lhs, call(fn, *args, gen=gen)))

    core = "ops_core::"
    st = "ops_core_statement::"
    check(core + "check_parameters", "parameters", len(params))
    check(core + "check_indices", "indices", 0)
    if auth:
        env = "core::ops_core_envelope::"
        suite = "core::ops_core_suite::"
        checks.append(("policy_inputs", struct("core::envelope::PublicPolicy", {k: k for k in POLICY})))
        check(env + "select_policy", "policy_inputs", lhs="policy", gen=[0] * 4)
        checks.append(("holder_used_start", ("repeat", "false", c)))
        check(
            suite + "credential_mode_flags",
            "credential_count",
            at("bounds", 0),
            "signature_mode",
            *DISCLOSURE,
            lhs="credential_flags",
            gen=[c],
        )
        check(suite + "empty_dataset", lhs="dataset_start", gen=[d])
        checks.append((("credential_index_0", "u32"), 0))
        check(
            env + "open_slot_selected",
            "credential_0",
            "credential_proof_0",
            at("counts", 0),
            at("credential_flags", 0),
            at("credential_quad_bounds", 0),
            "credential_index_0",
            "request_digest",
            "signature_mode",
            [at(block, 0) for block in BLOCKS],
            "policy",
            "envelope_0",
            "holder_evidence",
            lhs=("opened_0", "issuer_0", "used_0"),
            gen=[q, c, 0, 0, 0, 0],
        )
        check(env + "merge_coverage", "holder_used_start", "used_0", lhs="holder_used_0")
        check(suite + "append_credential", "dataset_start", "opened_0", 0, lhs="facts_0")
        check(
            suite + "append_verified_issuer",
            "facts_0",
            "opened_0",
            "issuer_0",
            at("credential_flags", 0),
            q,
            lhs="dataset_0",
        )
        check("core::ops_closed_dataset::named", "dataset_0", 0, q, lhs="dataset")
        check(
            env + "check_selected_holders",
            "request_digest",
            "holder_used_0",
            "holder_evidence",
            gen=[0, c],
        )
        check(
            "core::" + st + "check_suite_dataset",
            [call("opened_0.message")],
            [call("issuer_0.enc")],
            [call("opened_0.content")],
            "credential_count",
            "presentation_salt",
            "input_commitment",
        )
    else:
        check(
            core + "open_dataset",
            "credentials",
            "counts",
            "credential_count",
            "bounds",
            lhs="dataset",
            gen=[c, q, d],
        )
        check(
            st + "check_dataset",
            "credentials",
            "counts",
            "credential_count",
            "presentation_salt",
            "input_commitment",
            "signature_mode",
        )

    def param(j):
        require(0 <= j < len(params), "parameter range")
        return at("parameters", j)

    for i, n in enumerate(nodes):
        variables = n["vars"]
        width = len(variables)
        require(len(set(variables)) == width and n["capacity"] == r, "schema")
        # A schema without variables still occupies one phantom unbound column.
        phys = max(1, width)
        t = f"t{i}"
        # A projection to every column of its input shares the input's table.
        shared = table_of(nodes, i) != i
        if not shared:
            private(t, f"Table<{r},{phys}>")

        def schema(j, i=i):
            require(0 <= j < i, "backward edge")
            return nodes[j]["vars"]

        def columns(j, dest):
            src = schema(j)
            pad = max(1, len(src))
            return [src.index(v) if v in src else pad for v in dest] or [pad]

        kind, *args = n["op"]
        if kind == "scan":
            (slots,) = args
            eq(len(slots), 3, "triple")
            eq({s["v"] for s in slots if "v" in s}, set(variables), "scan schema")
            private(f"target_{i}", f"[u32;{d}]")
            private(f"source_{i}", f"[u32;{r}]")
            check(
                core + "scan",
                "dataset.rows",
                "dataset.active",
                [variables.index(s["v"]) if "v" in s else phys for s in slots],
                [param(s["p"]) if "p" in s else call("unbound") for s in slots],
                t,
                f"target_{i}",
                f"source_{i}",
            )
        elif kind == "join":
            a, b = args
            eq(set(variables), set(schema(a)) | set(schema(b)), "join schema")
            check(
                "core::ops_closed_join::join_bound",
                f"t{a}",
                f"t{b}",
                columns(a, variables),
                columns(b, variables),
                f"closed_pairs_{i}",
                t,
            )
        elif kind == "project":
            (a,) = args
            if shared:
                checks.append((t, f"t{table_of(nodes, a)}"))
            else:
                check(core + "project", f"t{a}", columns(a, variables), t)
        elif kind == "values":
            (values,) = args
            require(all(len(row) == width for row in values), "VALUES width")
            check(core + "values", [[param(j) for j in row] for row in values], t)
        elif kind in ("closed", "filter"):
            a, pred = args
            eq(variables, schema(a), "filter schema")
            if kind == "closed":
                require(
                    pred[0] == "not" and pred[1][0] == "semi" and len(pred) == len(pred[1]) == 2,
                    "negation scope",
                )
                b = pred[1][1]
                pos, neg = f"closed_predicate_{i}_1", f"closed_predicate_{i}_0"
                check(
                    "core::ops_closed_negation::semi_join_bound",
                    f"t{a}",
                    f"t{b}",
                    columns(b, variables),
                    lhs=pos,
                )
                check("core::ops_closed_common::combine", pos, pos, 0, lhs=neg)
            else:
                op, left, right = pred
                require(
                    op == "Greater" and params[right["p"]]["term"].endswith("#integer>"),
                    "numeric comparison",
                )
                col = variables.index(left["v"])
                if auth:
                    private(f"reads_{i}", f"[[core::suite_entry::BoundedTermOpening<65,64,16>;1];{r}]")
                    check(
                        "core::ops_core_reads::check_profiled",
                        f"t{a}",
                        f"reads_{i}",
                        [col],
                        [2 | 4],
                        "parameters",
                        lhs=f"view_{i}",
                    )

                def step(op, parameter, b=0, comparison=0):
                    return struct(
                        "ops_core_expr::Step",
                        {"op": op, "a": 0, "b": b, "parameter": parameter, "comparison": comparison},
                    )

                neg = f"predicate_{i}"
                # The two load steps have no read. Greater compares an
                # opened column (read index zero) to the integer on its right.
                reads = [f"reads_{i}", [(0, 0, "false"), (0, 0, "false"), (2, 0, "false")]]
                check(
                    "ops_core_expr::evaluate_opened" if auth else "ops_core_expr::evaluate_indexed",
                    f"view_{i}" if auth else f"t{a}",
                    "parameters",
                    "indices",
                    [step(0, col), step(1, right["p"]), step(2, 0, b=1, comparison=3)],
                    *(reads if auth else []),
                    lhs=neg,
                )
            check(core + "filter", f"t{a}", neg, t)
        else:
            raise Reject(f"out of scope {kind}")
        check(core + "check_bound", t, at("bounds", 2))
    form = p["form"].lower()
    check(core + form, f"t{p['result']}", *labels, "result")
    if auth:
        check(st + "check_policy", *(k for k in POLICY if k not in ("issuer_root", "issuer_depth")))
    for i, n in enumerate(nodes):
        if n["op"][0] == "join":
            private(f"closed_pairs_{i}", f"[[u32;2];{r}]")
    return imports, fields, checks


def validate(source, p):
    imports, fields, checks = obligations(p)
    actual = Parser(source).program()
    for group, got, want in zip(
        ("import", "ABI", "statement"), actual, (imports, fields, checks), strict=True
    ):
        for i, (a, b) in enumerate(zip(got, want)):
            eq(a, b, f"{group} {i}")
        eq(len(got), len(want), group + " count")
    return {"fields": len(fields), "statements": len(checks), "nodes": len(p["nodes"])}


def controls():
    yield "join", "missing-call", "    ops_core::check_bound(t2, bounds[2]);", ""
    yield "join", "swap-inputs", "join_bound(t0, t1,", "join_bound(t1, t0,"
    yield "join", "column", "[0, 1, 2], [0, 2, 1]", "[0, 1, 2], [0, 1, 2]"
    yield "join", "parameter", "parameters[1]", "parameters[0]"
    yield "join", "project", "project(t2, [0]", "project(t2, [1]"
    yield "absence", "negation", "_2_1, closed_predicate_2_1, 0", "_2_1, closed_predicate_2_1, 1"
    yield "absence", "wrong-release", "select(t3, labels, result)", "select(t0, labels, result)"
    yield "signed", "opening", "counts[0],credential_flags", "counts[1],credential_flags"
    yield "signed", "graph-view", "named(dataset_0, 0, 4)", "named(dataset_0, 0, 5)"
    yield (
        "signed",
        "policy-order",
        "check_policy(holder_required, holder_issuers_present,",
        "check_policy(holder_issuers_present, holder_required,",
    )
    yield "signed", "visibility", "issuer_root: pub Field", "issuer_root: Field"
    yield "signed", "policy", "select_policy::<0,0,0,0>", "select_policy::<0,1,0,0>"
    yield "signed_filter", "read-family", "(2, 0, false)", "(1, 0, false)"
    yield "signed_filter", "read-column", "(2, 0, false)", "(2, 1, false)"
    yield "signed_filter", "read-order", "(2, 0, false)", "(2, 0, true)"
    yield "signed_filter", "read-profile", "[1], [6], parameters", "[1], [2], parameters"
    yield (
        "signed_filter",
        "missing-read",
        "    let view_1 = core::ops_core_reads::check_profiled(t0, reads_1, [1], [6], parameters);",
        "",
    )
    yield "ask", "unknown-syntax", "ops_core::ask(t1, result);", "if true { ops_core::ask(t1, result); }"
    yield "ask", "extra-code", "ops_core::ask(t1, result);", "ops_core::ask(t1, result); extra();"


def main(sites):
    records = []
    for path in sorted(FIX.glob("*/plan.json")):
        p = read(path)
        src = (path.parent / p["package"] / "src/main.nr").read_text()
        case = path.parent.name
        row = {
            "case": case,
            "plan_sha256": digest(path),
            "mode": p["mode"],
            "plan_hash": p["plan_hash"],
            "main_sha256": sha(src.encode()),
        }
        try:
            eq(p["package"], "query_" + p["plan_hash"][2:], "package")
            t = tomllib.loads((path.parent / "honest.toml").read_text())
            eq(t["parameters"], [x["cell"] for x in p["parameters"]], "term vector")
            eq(t["indices"], [0], "index padding")
            eq(t["bounds"], p["bounds"], "request bounds")
            if p["mode"] == "CanonicalEnvelope":
                eq(t["credential_quad_bounds"], p["quad_bounds"], "credential bounds")
            row.update(status="valid", **validate(src, p))
        except Reject as e:
            row.update(status="rejected", reason=str(e))
        records.append(row)
    eq({r["case"] for r in records}, set(sites), "fixture inventory")
    snapshot("wiring", records)
    faults = []
    for case, name, before, after in controls():
        base = FIX / case
        p = read(base / "plan.json")
        src = (base / p["package"] / "src/main.nr").read_text()
        validate(src, p)
        eq(src.count(before), 1, name + " edit sites")
        alt = src.replace(before, after)
        row = {
            "case": case,
            "id": name,
            "before": before,
            "after": after,
            "main_sha256": sha(src.encode()),
            "altered_sha256": sha(alt.encode()),
        }
        try:
            validate(alt, p)
            row.update(status="missed")
        except Reject as e:
            row.update(status="detected", reason=str(e))
        faults.append(row)
    eq(len({r["id"] for r in faults}), 19, "fault inventory")
    snapshot("validator_controls", faults)
    print([(r["case"], r["status"], r.get("reason", "")) for r in records])
    print([(r["id"], r["status"]) for r in faults])
    require(
        all(r["status"] == "valid" for r in records) and all(r["status"] == "detected" for r in faults),
        "validator finding",
    )
