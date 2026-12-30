// Compiled only: what a TypeScript user writes.
import { BranchKeys, IndexedDbStore, init, Replica, WebSocketTransport } from "@sparq-org/e2ee-sync";
import type { Answer, RecordStore, SyncReport } from "@sparq-org/e2ee-sync";

export async function example(signal: AbortSignal): Promise<Answer> {
  await init();
  const keys = new BranchKeys(["bob"], new Date("2030-01-01"));
  const replica = await Replica.open({ store: "notes", invitations: [keys.admin()], prune: true });
  const commit: string | undefined = await replica.update("INSERT DATA { <urn:a> <urn:b> <urn:c> }");
  const report: SyncReport = await replica.sync("wss://broker.example/");
  const connect = (stop: AbortSignal) =>
    WebSocketTransport.connect("wss://broker.example/", { signal: stop, patience: 5_000 });
  await replica.follow(connect, { signal, onSync: ({ accepted }) => console.log(accepted, commit, report) });
  await replica.close();
  await IndexedDbStore.delete("notes");
  // @ts-expect-error a replica is opened, not constructed
  new Replica();
  return replica.query("ASK {}");
}

export const store: RecordStore = {
  names: () => [],
  read: () => new Uint8Array(),
  write: () => {},
  remove: () => {},
  persisted: async () => {},
};
