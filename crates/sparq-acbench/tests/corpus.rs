//! The corpora are what their parameters promise, on every machine.

use sha2::{Digest, Sha256};
use sparq_acbench::{
    consortium, financial, personal, project_mgmt, Audience, AudienceMix, CompiledPolicy,
    ConstraintComplexity, GenParams, IntentRow, Scope,
};

/// Everything that one generator returns.
struct Corpus {
    name: &'static str,
    data: Vec<String>,
    intents: Vec<IntentRow>,
    policies: [Vec<CompiledPolicy>; 3],
    /// The groups, decisions, queries and writes.
    rest: String,
}

fn corpora(params: &GenParams) -> [Corpus; 4] {
    macro_rules! corpus {
        ($module:ident $(, $churn:ident)?) => {{
            let ds = $module::generate(params);
            Corpus {
                name: stringify!($module),
                data: ds.data_nquads,
                intents: ds.intents,
                policies: [ds.wac_policy, ds.acp_policy, ds.odrl_policy],
                rest: format!(
                    "{:?}",
                    (ds.group_memberships, ds.expected_decisions, ds.queries $(, ds.$churn)?)
                ),
            }
        }};
    }
    [
        corpus!(personal),
        corpus!(project_mgmt, churn_steps),
        corpus!(financial),
        corpus!(consortium, embargo_flips),
    ]
}

impl Corpus {
    fn hash(&self) -> String {
        let text = format!(
            "{:?}",
            (&self.data, &self.intents, &self.policies, &self.rest)
        );
        hex::encode(Sha256::digest(text))
    }
}

/// Parameters that use every knob.
fn detailed() -> GenParams {
    GenParams {
        seed: u64::MAX,
        sf: 2,
        container_depth: 3,
        acl_coverage: 0.5,
        group_nesting_depth: 3,
        members_per_group: 5,
        mix: AudienceMix {
            public: 0.2,
            private: 0.3,
            shared: 0.5,
        },
        policies_per_resource: 4,
        constraint_complexity: ConstraintComplexity::Compound,
        n_agents: 7,
    }
}

/// Results of different machines can only be compared if both had the same corpus. If a
/// generator is changed on purpose, put the new hashes here.
#[test]
fn the_corpora_are_the_same_everywhere() {
    let hashes = |params: &GenParams| corpora(params).map(|corpus| (corpus.name, corpus.hash()));
    let pinned = |hashes: [&str; 4]| {
        let names = ["personal", "project_mgmt", "financial", "consortium"];
        let mut hashes = hashes.into_iter().map(str::to_owned);
        names.map(|name| (name, hashes.next().unwrap()))
    };
    assert_eq!(
        hashes(&GenParams::smoke()),
        pinned([
            "11259ed038df683231cfeeb29672b9072b9bec67e821a15b50ad96dfd60096b0",
            "41145bd010fd3aea30497795bc02f67dc26fe000d587260d643c26f25b678926",
            "37d8409bdf3a223b8686204ce8951c4835c0c4dbcbf3edb9a491b974f5a2060e",
            "82c2edb2073e674c42b056fced0bb1301ff59aebe64615ce5ac574a92746794e"
        ])
    );
    assert_eq!(
        hashes(&detailed()),
        pinned([
            "536760a6836620ffdcd7bededd0b547ad1ab9bf223a5c5e4f04ba96b3cd9cfb2",
            "0c930495bb1089de49b4fea819580285a848fd8125fe5c058b1e57ee430f32d9",
            "a66c3f9a4687a9264c93d0c907be0a67550794ee79bf3303c59ee3de25679880",
            "5914c77090e5c5c93b690a62d57291cb422bc816f1fe63da07505e8ed9895888"
        ])
    );
}

/// The table in the documentation of `GenParams`.
#[test]
fn each_knob_changes_the_corpora_that_the_documentation_names() {
    type Turn = fn(&mut GenParams);
    let knobs: [(&str, Turn, [bool; 4]); 10] = [
        ("seed", |p| p.seed = 43, [true, true, false, true]),
        ("sf", |p| p.sf = 2, [true; 4]),
        (
            "container_depth",
            |p| p.container_depth = 3,
            [true, false, false, false],
        ),
        (
            "acl_coverage",
            |p| p.acl_coverage = 0.9,
            [true, false, false, false],
        ),
        (
            "group_nesting_depth",
            |p| p.group_nesting_depth = 2,
            [true, false, false, false],
        ),
        (
            "members_per_group",
            |p| p.members_per_group = 7,
            [true, true, false, true],
        ),
        (
            "mix",
            |p| {
                p.mix = AudienceMix {
                    public: 0.5,
                    private: 0.3,
                    shared: 0.2,
                }
            },
            [true, true, false, false],
        ),
        (
            "policies_per_resource",
            |p| p.policies_per_resource = 3,
            [false, true, true, false],
        ),
        (
            "constraint_complexity",
            |p| p.constraint_complexity = ConstraintComplexity::Temporal,
            [false, false, true, false],
        ),
        ("n_agents", |p| p.n_agents = 1, [true, true, false, false]),
    ];
    let mut start = GenParams::smoke();
    start.members_per_group = 8;
    let before = corpora(&start).map(|corpus| corpus.hash());
    for (knob, turn, expected) in knobs {
        let mut params = start.clone();
        turn(&mut params);
        let mut before = before.iter();
        let changed = corpora(&params).map(|corpus| corpus.hash() != *before.next().unwrap());
        assert_eq!(changed, expected, "{knob}");
    }
}

/// Twice the scale factor adds twice as much data, not eight or sixteen times.
#[test]
fn the_data_grows_with_the_scale_factor() {
    let sizes = |sf| {
        let mut params = GenParams::smoke();
        params.sf = sf;
        corpora(&params).map(|corpus| corpus.data.len())
    };
    let ([small, medium, large], names) = (
        [sizes(4), sizes(8), sizes(16)],
        corpora(&GenParams::smoke()).map(|corpus| corpus.name),
    );
    for (i, name) in names.into_iter().enumerate() {
        assert!(medium[i] > small[i], "{name}");
        assert_eq!(large[i] - medium[i], 2 * (medium[i] - small[i]), "{name}");
    }
}

/// `mix` and `acl_coverage` are shares of the resources, also when they are drawn one by one.
#[test]
fn the_shares_are_those_of_the_parameters() {
    let mut params = GenParams::smoke();
    params.sf = 20;
    params.policies_per_resource = 1;
    params.mix = AudienceMix {
        public: 0.4,
        private: 0.2,
        shared: 0.4,
    };
    params.acl_coverage = 0.25;
    let [personal, project_mgmt, ..] = corpora(&params);
    for (corpus, resources, prefix) in [(personal, 700, "resource"), (project_mgmt, 800, "doc/")] {
        // The policies that a resource has of its own.
        let share = |audience: fn(&Audience) -> bool| {
            let own = corpus.intents.iter().filter(|row| {
                row.scope == Scope::Resource
                    && row.resource_uri.contains(prefix)
                    && audience(&row.audience)
            });
            f64::from(u32::try_from(own.count()).unwrap()) / f64::from(resources)
        };
        let public = share(|audience| *audience == Audience::Public);
        let shared = share(|audience| {
            matches!(
                audience,
                Audience::Group(_) | Audience::ClientRestricted { .. }
            )
        });
        let private = share(|audience| matches!(audience, Audience::Agent(_)));
        let one_app = share(|audience| matches!(audience, Audience::ClientRestricted { .. }));
        // In U2 the policies of the project are enough for a private document, and nothing
        // is for one app only. In U1 a quarter of what is shared is.
        let personal = f64::from(u8::from(corpus.name == "personal"));
        for (found, expected) in [
            (public, 0.4),
            (shared, 0.4),
            (private, 0.05 * personal),
            (one_app, 0.1 * personal),
        ] {
            assert!(
                (found - expected).abs() < 0.04,
                "{}: {found} for {expected}",
                corpus.name
            );
        }
    }
}
