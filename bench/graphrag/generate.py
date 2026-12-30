#!/usr/bin/env python3
"""Write the documents of a made-up company, and questions about them.

The output depends on the seed only. Each document is a named graph, so a fact can name its source.
Usage: generate.py OUT_DIR [--seed N] [--per-template N]
"""

import argparse
import json
import random
from pathlib import Path

HERE = Path(__file__).resolve().parent
TERMS = "https://company.example/terms#"
THING = "https://company.example/id/"
DOCS = "https://company.example/docs/"
RDF_TYPE = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type"
RDFS = "http://www.w3.org/2000/01/rdf-schema#"
XSD = "http://www.w3.org/2001/XMLSchema#"

FIRST = """Ada Bilal Carmen Dmitri Elena Farid Grace Hiro Ines Jamal Keiko Lars Mira Nadia Oskar Priya
Quentin Rosa Samuel Tova Ugo Vera Wim Xenia Yusuf Zofia Amara Boris Chiara Diego""".split()
LAST = """Abbott Bianchi Costa Dubois Eriksson Fischer Garcia Haddad Ivanov Jansen Kowalski Lindqvist
Moreau Nakamura Okafor Petrov Quinn Rossi Schmidt Tanaka Ueda Varga Weber Yilmaz Zhang""".split()
DIVISIONS = {
    "Commerce": ["Payments", "Storefront", "Logistics"],
    "Platform": ["Infrastructure", "Data", "Security"],
    "Customer": ["Support", "Marketing", "Accounts"],
    "Corporate": ["Finance", "People", "Legal"],
}
BIRDS = """Avocet Bittern Curlew Dunlin Egret Falcon Gannet Heron Ibis Jackdaw Kestrel Lapwing Merlin
Nightjar Osprey Plover Quail Raven Sandpiper Tern Upupa Vulture Whimbrel Yellowhammer Bunting Chaffinch
Dipper Fieldfare Goldcrest Harrier Kingfisher Linnet Magpie Nuthatch Oriole Pipit Redstart Shrike
Turnstone Wagtail Whinchat Woodlark Wryneck Blackcap Brambling Cormorant Dotterel Firecrest""".split()
SUBJECTS = """Invoice Ledger Checkout Catalogue Inventory Shipping Refund Voucher Search Session Identity
Audit Metrics Billing Fraud Tax Payroll Contract Ticket Chatbot Newsletter Profile Consent Address
Currency Pricing Returns Courier Warehouse Review Loyalty Wishlist Recommendation Alert Backup Secrets
Certificate Feature Webhook Report""".split()
KINDS = ["API", "gateway", "worker", "database"]
PLACES = {
    "Portugal": ["Lisbon", "Porto"],
    "Poland": ["Gdansk", "Krakow"],
    "Japan": ["Osaka", "Sapporo"],
    "Canada": ["Halifax", "Winnipeg"],
    "Kenya": ["Nairobi"],
    "Chile": ["Valparaiso"],
}
STREETS = "Harbour Mill Station Orchard Castle Bridge Garden Market Tower Canal".split()
LANGUAGES = ["Rust", "Go", "Java", "Python", "TypeScript", "Kotlin"]
PLATFORMS = ["Cobalt cluster", "Amber cluster", "Slate cluster", "Edge nodes", "Batch farm"]
SYMPTOMS = ["Timeouts", "Wrong totals", "Lost messages", "Login failures", "Slow pages", "Empty results"]
CAUSES = ["expired certificate", "full disk", "bad deployment", "memory leak", "lock contention",
          "misconfigured firewall", "corrupt cache"]
ROLES = ["BackendEngineer", "DataEngineer", "MobileEngineer", "Designer", "ProductManager", "SupportAgent"]


class Dataset:
    def __init__(self):
        self.quads = []
        self.name = {}

    def iri(self, kind, label):
        """A new thing. Two things may share a label, never an IRI."""
        base = THING + kind + "/" + label.lower().replace(" ", "-")
        iri, n = base, 2
        while iri in self.name:
            iri, n = f"{base}-{n}", n + 1
        self.name[iri] = label
        return iri

    def add(self, doc, s, p, o):
        p = p if ":" in p else TERMS + p
        o = f"<{o}>" if o.startswith("http") else o
        self.quads.append(f"<{s}> <{p}> {o} <{DOCS}{doc}> .")

    def thing(self, doc, iri, cls):
        self.add(doc, iri, RDF_TYPE, TERMS + cls)
        self.add(doc, iri, RDFS + "label", json.dumps(self.name[iri]))


def company(rng):
    d = Dataset()
    text = lambda s: json.dumps(s, ensure_ascii=False)
    offices = []
    for country, cities in PLACES.items():
        c = d.iri("place", country)
        d.thing("offices", c, "Country")
        for city in cities:
            t = d.iri("place", city)
            d.thing("offices", t, "City")
            d.add("offices", t, "locatedIn", c)
            o = d.iri("office", f"{city} office")
            d.thing("offices", o, "Office")
            d.add("offices", o, "locatedIn", t)
            d.add("offices", o, "address", text(f"{rng.randint(1, 99)} {rng.choice(STREETS)} Street"))
            offices.append(o)
    platforms = [d.iri("platform", p) for p in PLATFORMS]
    for p in platforms:
        d.thing("platforms", p, "Platform")

    birds = iter(rng.sample(BIRDS, len(BIRDS)))
    teams, departments, people, unit_of = [], [], [], {}
    for division, names in DIVISIONS.items():
        top = d.iri("division", f"{division} division")
        d.thing("org-chart", top, "Division")
        boss = None
        for name in names:
            dep = d.iri("department", f"{name} department")
            departments.append(dep)
            d.thing("org-chart", dep, "Department")
            d.add("org-chart", dep, "partOf", top)
            head = None
            for _ in range(4):
                team = d.iri("team", f"{next(birds)} team")
                teams.append(team)
                doc = "teams/" + team.rsplit("/", 1)[1]
                d.thing(doc, team, "Team")
                d.add("org-chart", team, "partOf", dep)
                d.add(doc, team, "channel", text("#" + team.rsplit("/", 1)[1].replace("-team", "")))
                lead = None
                for i in range(rng.randint(5, 8)):
                    label = f"{rng.choice(FIRST)} {rng.choice(LAST)}"
                    person = d.iri("person", label)
                    people.append(person)
                    unit_of[person] = team
                    d.thing(doc, person, rng.choice(ROLES))
                    d.add(doc, person, "leads" if i == 0 else "memberOf", team)
                    if i > 0:
                        d.add(doc, person, "reportsTo", lead)
                    else:
                        lead = person
                        if head:
                            d.add("org-chart", lead, "reportsTo", head)
                        else:
                            head = lead
                            if boss:
                                d.add("org-chart", head, "reportsTo", boss)
                            else:
                                boss = head
                    hr = "directory/" + label.split()[1][0].lower()
                    d.add(hr, person, "email", text(person.rsplit("/", 1)[1].replace("-", ".") + "@company.example"))
                    d.add(hr, person, "phone", text(str(rng.randint(1000, 9999))))
                    d.add(hr, person, "startDate",
                          f'"20{rng.randint(12, 25)}-{rng.randint(1, 12):02}-{rng.randint(1, 28):02}"^^<{XSD}date>')
                    d.add(hr, person, "worksAt", rng.choice(offices))

    systems = []
    for label in rng.sample([f"{s} {k}" for s in SUBJECTS for k in KINDS], 120):
        kind = "Database" if label.endswith("database") else "Service"
        system = d.iri("system", label)
        doc = "systems/" + system.rsplit("/", 1)[1]
        d.thing(doc, system, kind)
        d.add(doc, system, "maintainedBy", rng.choice(teams))
        d.add(doc, system, "runsOn", rng.choice(platforms))
        d.add(doc, system, "writtenIn", text(rng.choice(LANGUAGES)))
        # Only on systems from before, so nothing depends on itself.
        for other in rng.sample(systems, min(len(systems), rng.choice([0, 1, 1, 2]))):
            d.add(doc, system, "directlyDependsOn", other)
        systems.append(system)
    incidents = []
    for n in range(160):
        incident = d.iri("incident", f"INC-{1000 + n * 7}")
        month = rng.randint(1, 12)
        doc = f"incidents/2026-{month:02}"
        system = rng.choice(systems)
        d.thing(doc, incident, "Incident")
        d.add(doc, incident, RDFS + "comment", text(f"{rng.choice(SYMPTOMS)} in the {d.name[system]}"))
        d.add(doc, incident, "affects", system)
        d.add(doc, incident, "reportedBy", rng.choice(people))
        d.add(doc, incident, "severity", text(rng.choice(["low", "medium", "high"])))
        d.add(doc, incident, "cause", text(rng.choice(CAUSES)))
        d.add(doc, incident, "began",
              f'"2026-{month:02}-{rng.randint(1, 28):02}T{rng.randint(0, 23):02}:{rng.randint(0, 59):02}:00Z"^^<{XSD}dateTime>')
        incidents.append(incident)
    projects = []
    for colour in "Crimson Indigo Olive Coral Ivory Maroon Teal Violet Umber Saffron".split():
        for thing in ("Compass", "Lantern", "Anchor"):
            project = d.iri("project", f"Project {colour} {thing}")
            doc = "projects/" + project.rsplit("/", 1)[1]
            d.thing(doc, project, "Project")
            d.add(doc, project, "ownedBy", rng.choice(departments))
            d.add(doc, project, "status", text(rng.choice(["planned", "running", "paused", "done"])))
            d.add(doc, project, "deadline",
                  f'"2027-{rng.randint(1, 12):02}-{rng.randint(1, 28):02}"^^<{XSD}date>')
            for team in rng.sample(teams, rng.randint(1, 4)):
                d.add(doc, team, "contributesTo", project)
            projects.append(project)
    # Only names that mean one person can stand in a question.
    unique = [p for p in people if list(d.name.values()).count(d.name[p]) == 1]
    return d, {
        "person": unique,
        "team": teams,
        "department": departments,
        "office": offices,
        "system": systems,
        "incident": incidents,
        "project": projects,
        "platform": platforms,
    }


# (id, part, kind of question, what {x} is, wordings, answer pattern). The settings were chosen on
# the "dev" questions. The "test" questions have other templates, so they ask for other things.
TEMPLATES = [
    ("email", "dev", "one step", "person",
     ["What is the email address of {x}?", "How can I write to {x}?", "Where do I send a mail for {x}?"],
     "{x} :email ?a"),
    ("language", "dev", "one step", "system",
     ["Which language is the {x} written in?", "What do I need to know to read the code of the {x}?",
      "In what programming language did they build the {x}?"], "{x} :writtenIn ?a"),
    ("cause", "dev", "one step", "incident",
     ["What was the cause of {x}?", "Why did {x} happen?", "What went wrong in {x}?"], "{x} :cause ?a"),
    ("deadline", "test", "one step", "project",
     ["What is the deadline of {x}?", "When does {x} have to be finished?", "By which day must {x} be ready?"],
     "{x} :deadline ?a"),
    ("address", "test", "one step", "office",
     ["What is the street address of the {x}?", "Where exactly do I find the {x}?",
      "Which street is the {x} in?"], "{x} :address ?a"),
    ("channel", "test", "one step", "team",
     ["What is the chat channel of the {x}?", "Where can I chat with the {x}?",
      "In which room does the {x} talk?"], "{x} :channel ?a"),

    ("maintains", "dev", "list", "team",
     ["Which systems does the {x} maintain?", "What does the {x} look after?",
      "Which software is the {x} responsible for?"], "?a :maintainedBy {x}"),
    ("reported", "dev", "list", "person",
     ["Which incidents were reported by {x}?", "Which problems did {x} raise?",
      "What outages did {x} tell us about?"], "?a :reportedBy {x}"),
    ("projects", "dev", "list", "department",
     ["Which projects are owned by the {x}?", "What is the {x} running as projects?",
      "Which projects belong to the {x}?"], "?a :ownedBy {x}"),
    ("hits", "test", "list", "system",
     ["Which incidents affected the {x}?", "When did the {x} have trouble? Name the incidents.",
      "List the outages of the {x}."], "?a :affects {x}"),
    ("runs", "test", "list", "platform",
     ["Which systems run on the {x}?", "What is deployed to the {x}?", "What does the {x} host?"],
     "?a :runsOn {x}"),
    ("contributors", "test", "list", "project",
     ["Which teams contribute to {x}?", "Who is helping with {x}?", "Which teams work on {x}?"],
     "?a :contributesTo {x}"),

    ("lead-of-system", "dev", "several steps", "system",
     ["Who leads the team that maintains the {x}?", "Who is in charge of the people behind the {x}?",
      "Whom do I ask for if I need the head of the team that looks after the {x}?"],
     "{x} :maintainedBy ?t . ?a :leads ?t"),
    ("reporter-office", "dev", "several steps", "incident",
     ["At which office does the person who reported {x} work?", "Where does the reporter of {x} work?",
      "Which office was {x} reported from?"], "{x} :reportedBy ?p . ?p :worksAt ?a"),
    ("lead-email", "test", "several steps", "team",
     ["What is the email address of the person who leads the {x}?", "How do I write to the head of the {x}?",
      "Where do I send a mail for the lead of the {x}?"], "?p :leads {x} . ?p :email ?a"),
    ("incident-team", "test", "several steps", "incident",
     ["Which team maintains the system that {x} affected?", "Who has to repair what broke in {x}?",
      "Which team looks after the system that had {x}?"], "{x} :affects ?s . ?s :maintainedBy ?a"),
    ("incident-lead", "test", "several steps", "incident",
     ["Who leads the team that maintains the system that {x} affected?",
      "Who is the head of the team whose system had {x}?",
      "{x} hit one of our systems. Who runs the team behind it?"],
     "{x} :affects ?s . ?s :maintainedBy ?t . ?a :leads ?t"),

    ("dependencies", "dev", "conclusion", "system",
     ["What does the {x} depend on, directly or indirectly?", "What has to be up for the {x} to work?",
      "List everything that the {x} needs."], "{x} :dependsOn ?a"),
    ("country", "dev", "conclusion", "person",
     ["In which country is {x} based?", "From which country does {x} work?",
      "Which country's holidays apply to {x}?"], "{x} :basedIn ?a . ?a a :Country"),
    ("members", "dev", "conclusion", "team",
     ["Who is a member of the {x}?", "Which people are in the {x}, including its lead?",
      "Name everybody in the {x}."], "?a :memberOf {x}"),
    ("dependants", "test", "conclusion", "system",
     ["Which systems depend on the {x}, directly or indirectly?", "What breaks if the {x} goes down?",
      "Who needs the {x}? List all systems."], "?a :dependsOn {x}"),
    ("division", "test", "conclusion", "team",
     ["Which division is the {x} part of?", "In which division do I find the {x}?",
      "Which division does the {x} belong to?"], "{x} :partOf ?a . ?a a :Division"),
    ("bosses", "test", "conclusion", "person",
     ["Who are all the people above {x}?", "Under whom does {x} work, up to the top?",
      "Name every direct and indirect manager of {x}."], "{x} :worksUnder ?a"),
    ("engineers", "test", "conclusion", "team",
     ["Which engineers are members of the {x}?", "Name the engineers in the {x}, including the lead.",
      "Who does engineering in the {x}?"], "?a :memberOf {x} . ?a a :Engineer"),
]


def questions(rng, d, things, per_template):
    """Three times as many as needed: evaluate.rs leaves out those without an answer."""
    for name, part, kind, wanted, wordings, pattern in TEMPLATES:
        pool = sorted(things[wanted])
        for i, iri in enumerate(rng.sample(pool, min(3 * per_template, len(pool)))):
            label = d.name[iri]
            question = wordings[i % len(wordings)].format(x=label)
            yield {
                "id": f"{name}-{i}",
                "part": part,
                "kind": kind,
                "question": question.replace("the Project", "Project"),
                "query": f"PREFIX : <{TERMS}> SELECT DISTINCT ?a WHERE {{ {pattern.replace('{x}', f'<{iri}>')} }}",
            }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path)
    parser.add_argument("--seed", type=int, default=2788)
    parser.add_argument("--per-template", type=int, default=12)
    args = parser.parse_args()
    rng = random.Random(args.seed)
    d, things = company(rng)
    args.out.mkdir(parents=True, exist_ok=True)
    (args.out / "company.nq").write_text("\n".join(d.quads) + "\n", encoding="utf-8")
    rows = [json.dumps(q, ensure_ascii=False) for q in questions(rng, d, things, args.per_template)]
    (args.out / "questions.jsonl").write_text("\n".join(rows) + "\n", encoding="utf-8")
    print(f"{len(d.quads)} statements in {len({q.rsplit(' ', 2)[1] for q in d.quads})} documents, {len(rows)} questions")


if __name__ == "__main__":
    main()
