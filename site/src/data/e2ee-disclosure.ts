// The disclosure statement of sparq's encrypted sync, as `STMT-1` of site/specs/e2ee-sparql.typ asks
// for. test/e2ee-disclosure.test.mjs compares it with the draft: the two quoted texts must be equal, and
// a change to what the draft says that a party learns fails until this text has been checked again.

/** The text of `ED-12`. */
export const REPLICA_PSEUDONYMS =
  "Everyone who can read a branch, including a member who joins later, can see a persistent pseudonym for every replica (in practice, every device) that has written to it, and can work out which writes came from the same replica, their causal order and how much each replica wrote, including from before that member joined. Query results and exports that contain Skolem IRIs carry the pseudonym of the replica that created each such node to whoever receives them, whether or not they can read the branch.";

/** The text of `QS-2`, to be shown before a query server is admitted. */
export const QUERY_SERVER_WARNING =
  "Whoever runs this server can read everything that it is given access to, every query and every answer, and can see who asks and when. Encryption does not protect the data from them. Ending the access of the server does not take back what it has read.";

export interface Party {
  /** Who it is. */
  who: string;
  /** The name of the same row in the draft's table "What each party learns". */
  draftRow: string;
  /** What they learn under Profile BR. */
  learns: string;
}

export const PARTIES: Party[] = [
  {
    who: "The broker",
    draftRow: "Storage host or relay",
    learns:
      "Which branches and epochs there are, under random names. Who publishes and who subscribes, how far each member has read, and which of their devices are connected. When each commit is made, the order of the commits, how many parts each has, and how large the parts are, roughly. Which parts are fetched. The public keys of the publishers and of the administrator. Which epoch follows which, and whether the old data is to be deleted. This is more than a storage host learns under Profile CS, the draft's other profile, which sparq does not implement.",
  },
  {
    who: "A Solid pod in the place of the broker, its owner, and whoever runs the server",
    draftRow: "Solid pod in the place of a relay (@sec-pod), its owner, and whoever runs the server",
    learns:
      "What a broker learns, and also the WebID of every member, with the key that they publish with and all their requests. Who may read and who may publish, even if they never do. Which member reads which upload, and when. Who listens for changes. The names of the branches' epochs are in the addresses of all requests, and so in the logs of the server.",
  },
  {
    who: "Someone who watches the network",
    draftRow: "Observer of the network, with TLS",
    learns:
      "With TLS: which servers you talk to, when, and how much. The broker has no TLS of its own, so put a proxy with TLS in front of it.",
  },
  {
    who: "A member",
    draftRow: "Authorised reader",
    learns:
      "The whole branch in the epochs that they have keys for, who wrote what, and a pseudonym and a counter for every replica.",
  },
  {
    who: "A query server that was invited, and whoever runs it",
    draftRow: "Query server that was admitted as a reader (@sec-query-server), and whoever runs it",
    learns: "What a member learns, and also every query, every answer, who asks, and when.",
  },
  {
    who: "Someone who joins later",
    draftRow: "Future joiner",
    learns:
      "The data as it was in the snapshot that they start from, or all of the history if they also get the old keys. The pseudonyms and counters of all replicas since the branch began.",
  },
  {
    who: "A removed member",
    draftRow: "Removed member",
    learns:
      "Everything that they saw. Also the encrypted data of their old epochs, if they can get hold of it, because they still have the keys.",
  },
  {
    who: "A broker or pod together with a removed member",
    draftRow: "Host or relay together with a removed member",
    learns:
      "The old encrypted data that the server kept, whatever the history policy says. Also what members write after the removal, if the server hides from them that the epoch has ended.",
  },
  {
    who: "A broker or pod together with a member",
    draftRow: "Host or relay together with a reader",
    learns:
      "Everything that the member can read, with authors and pseudonyms, linked to accounts, connections and times.",
  },
];

/** What a new epoch does with the history before it. The administrator chooses each time. */
export const HISTORY_POLICIES: { id: string; means: string }[] = [
  {
    id: "forward-only",
    means: "Only what is written from now on gets new keys. Former members can go on reading the epochs before.",
  },
  {
    id: "history-rekeyed",
    means:
      "The data is encrypted again under new keys, and the server is asked to delete the old encrypted data. Nobody can check that it does.",
  },
];
