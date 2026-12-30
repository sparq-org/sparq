import assert from "node:assert/strict";
import { test } from "node:test";
import { newWorkspace, parseWorkspace, WebWorkspaceStore } from "../src/index.ts";

test("the switcher marks only credentials workspaces", async () => {
  const records = new Map();
  const store = new WebWorkspaceStore({
    setItem: (key, value) => records.set(key, value),
    getItem: (key) => records.get(key) ?? null,
  });
  const old = newWorkspace("ordinary", "");
  assert.equal(parseWorkspace(old).type, undefined);
  await store.save(old);
  await store.save(newWorkspace("passes", "", "credentials"));
  const future = newWorkspace("future", "");
  await store.save({ ...future, type: "another" });
  const reopened = await store.load(future.id);
  await store.save({ ...reopened, name: "renamed" });
  assert.equal([...records.values()].map(JSON.parse).find((ws) => ws.name === "renamed").type, "another");
  const list = await store.list();
  assert.deepEqual(list.filter((ws) => ws.type).map((ws) => ws.name), ["passes"]);
  assert.equal(list.find((ws) => ws.name === "passes").type, "credentials");
});
