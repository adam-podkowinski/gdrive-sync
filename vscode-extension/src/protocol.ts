// Types and helpers for the `gdrive-sync --json` line protocol.
// Kept free of `vscode` imports so it can be unit-tested with plain Node.

export type ActionKind =
  | "create_remote_folder"
  | "upload"
  | "update"
  | "trash_remote"
  | "create_local_folder"
  | "download"
  | "delete_local"
  | "save_conflict_copy"
  | "adopt"
  | "forget"
  | "refresh"
  | "conflict";

export interface Action {
  kind: ActionKind;
  path: string;
  remote_id?: string;
  detail?: string;
}

export interface Summary {
  uploaded: number;
  updated: number;
  downloaded: number;
  folders_created: number;
  trashed_remote: number;
  deleted_local: number;
  conflict_copies: number;
  conflicts: string[];
  failed: number;
  dry_run: boolean;
}

export type CliEvent =
  | { type: "scanning"; dir: string }
  | { type: "warning"; message: string }
  | { type: "planned"; actions: Action[] }
  | { type: "action_started"; action: Action }
  | { type: "action_done"; action: Action }
  | { type: "action_failed"; action: Action; error: string }
  | { type: "finished"; summary: Summary }
  | { type: "auth_url"; url: string }
  | { type: "signed_in"; account: string }
  | { type: "signed_out" }
  | { type: "initialised"; dir: string; remote_id: string; url: string }
  | { type: "status"; dir: string; remote_id: string; last_sync: string | null; actions: Action[] }
  | { type: "fetched"; path: string; output: string }
  | { type: "url"; url: string }
  | { type: "created"; path: string }
  | { type: "watching"; dir: string }
  | { type: "doctor"; [k: string]: unknown }
  | { type: "error"; message: string; code: number };

/** Exit codes of the CLI. */
export const EXIT = { ok: 0, error: 1, partial: 2, setupNeeded: 3 } as const;

/** Splits a stream of chunks into complete lines, parsing each as JSON. */
export class LineParser {
  private buf = "";
  constructor(private readonly onEvent: (e: CliEvent) => void, private readonly onText: (line: string) => void) {}

  push(chunk: string): void {
    this.buf += chunk;
    let nl: number;
    while ((nl = this.buf.indexOf("\n")) >= 0) {
      this.line(this.buf.slice(0, nl));
      this.buf = this.buf.slice(nl + 1);
    }
  }

  end(): void {
    if (this.buf.length > 0) {
      this.line(this.buf);
      this.buf = "";
    }
  }

  private line(raw: string): void {
    const line = raw.replace(/\r$/, "");
    if (!line.trim()) {
      return;
    }
    try {
      const v = JSON.parse(line);
      if (v && typeof v === "object" && typeof v.type === "string") {
        this.onEvent(v as CliEvent);
        return;
      }
    } catch {
      /* not JSON: fall through */
    }
    this.onText(line);
  }
}

export type Direction = "outgoing" | "incoming" | "conflict";

export function directionOf(kind: ActionKind): Direction {
  switch (kind) {
    case "conflict":
      return "conflict";
    case "create_local_folder":
    case "download":
    case "delete_local":
    case "save_conflict_copy":
      return "incoming";
    default:
      return "outgoing";
  }
}

export function describeKind(kind: ActionKind): string {
  const labels: Record<ActionKind, string> = {
    create_remote_folder: "new folder → Drive",
    upload: "new → Drive",
    update: "modified → Drive",
    trash_remote: "deleted → Drive trash",
    create_local_folder: "new folder ← Drive",
    download: "← Drive",
    delete_local: "deleted in Drive",
    save_conflict_copy: "conflict copy ← Drive",
    adopt: "identical",
    forget: "gone",
    refresh: "unchanged",
    conflict: "changed on both sides"
  };
  return labels[kind];
}

export function summaryText(s: Summary): string {
  const parts: string[] = [];
  const add = (n: number, label: string) => n > 0 && parts.push(`${n} ${label}`);
  add(s.uploaded + s.updated, "uploaded");
  add(s.downloaded, "downloaded");
  add(s.folders_created, "folders created");
  add(s.trashed_remote + s.deleted_local, "deleted");
  add(s.conflict_copies, "conflict copies");
  add(s.conflicts.length, "conflicts");
  add(s.failed, "failed");
  const body = parts.length ? parts.join(", ") : "nothing to do";
  return s.dry_run ? `Dry run: ${body}` : body;
}

/** Converts an absolute path to the `/`-separated path relative to `root`, or undefined if outside. */
export function relativeTo(root: string, abs: string, sep = "/"): string | undefined {
  const norm = (p: string) => p.split(sep).join("/").replace(/\/+$/, "");
  const r = norm(root);
  const a = norm(abs);
  const caseInsensitive = sep === "\\";
  const [rc, ac] = caseInsensitive ? [r.toLowerCase(), a.toLowerCase()] : [r, a];
  if (ac === rc) {
    return "";
  }
  if (!ac.startsWith(rc + "/")) {
    return undefined;
  }
  return a.slice(r.length + 1);
}
