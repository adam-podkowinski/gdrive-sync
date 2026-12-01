import { strict as assert } from "assert";
import { test } from "node:test";
import { CliEvent, directionOf, LineParser, relativeTo, summaryText } from "../protocol";

test("LineParser handles split chunks, CRLF and non-JSON lines", () => {
  const events: CliEvent[] = [];
  const text: string[] = [];
  const p = new LineParser((e) => events.push(e), (t) => text.push(t));
  p.push('{"type":"scanning","dir":"/x"}\r\n{"type":"warn');
  p.push('ing","message":"hi"}\nplain text\n');
  p.push('{"type":"signed_out"}');
  p.end();
  assert.deepEqual(
    events.map((e) => e.type),
    ["scanning", "warning", "signed_out"]
  );
  assert.deepEqual(text, ["plain text"]);
});

test("relativeTo works for POSIX and Windows paths", () => {
  assert.equal(relativeTo("/home/u/proj", "/home/u/proj/src/a.ts"), "src/a.ts");
  assert.equal(relativeTo("/home/u/proj", "/home/u/proj"), "");
  assert.equal(relativeTo("/home/u/proj", "/home/u/project/a"), undefined);
  assert.equal(relativeTo("C:\\Work\\Proj", "c:\\work\\proj\\Docs\\x.md", "\\"), "Docs/x.md");
});

test("directions and summaries", () => {
  assert.equal(directionOf("upload"), "outgoing");
  assert.equal(directionOf("download"), "incoming");
  assert.equal(directionOf("conflict"), "conflict");
  const s = {
    uploaded: 2,
    updated: 1,
    downloaded: 0,
    folders_created: 0,
    trashed_remote: 0,
    deleted_local: 0,
    conflict_copies: 0,
    conflicts: ["a"],
    failed: 0,
    dry_run: true
  };
  assert.equal(summaryText(s), "Dry run: 3 uploaded, 1 conflicts");
});
