import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";
import { Cli, CliNotFoundError, CliResult } from "./cli";
import { CliEvent, EXIT, relativeTo, Summary, summaryText } from "./protocol";
import { ChangeNode, ChangesProvider, FolderStatus } from "./tree";

const STATE_FILE = ".gdrive-sync.json";
type Mode = "sync" | "push" | "pull";

interface RunOptions {
  /** Automatic runs don't pop notifications. */
  silent?: boolean;
  dryRun?: boolean;
  only?: string[];
  conflict?: string;
}

let controller: Controller | undefined;

export function activate(context: vscode.ExtensionContext): void {
  controller = new Controller(context);
}

export function deactivate(): void {
  controller?.dispose();
}

function cfg<T>(key: string): T {
  return vscode.workspace.getConfiguration("gdriveSync").get<T>(key) as T;
}

class Controller implements vscode.Disposable {
  private readonly log = vscode.window.createOutputChannel("GDrive Sync");
  private readonly cli = new Cli(this.log);
  private readonly tree = new ChangesProvider();
  private readonly status = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 50);
  private readonly disposables: vscode.Disposable[] = [];
  private readonly running = new Map<string, Promise<unknown>>();
  private readonly pendingAuto = new Map<string, NodeJS.Timeout>();
  private pollTimer: NodeJS.Timeout | undefined;
  private lastError: string | undefined;
  private busy = 0;

  constructor(private readonly context: vscode.ExtensionContext) {
    const reg = (id: string, fn: (...args: any[]) => unknown) =>
      this.disposables.push(vscode.commands.registerCommand(id, (...a) => this.guard(() => fn(...a))));

    reg("gdriveSync.signIn", () => this.signIn());
    reg("gdriveSync.signOut", () => this.signOut());
    reg("gdriveSync.init", () => this.init());
    reg("gdriveSync.sync", () => this.runAll("sync"));
    reg("gdriveSync.push", () => this.runAll("push"));
    reg("gdriveSync.pull", () => this.runAll("pull"));
    reg("gdriveSync.dryRun", () => this.runAll("sync", { dryRun: true }));
    reg("gdriveSync.refresh", () => this.refresh());
    reg("gdriveSync.menu", () => this.menu());
    reg("gdriveSync.compare", (x?: ChangeNode | vscode.Uri) => this.compare(x));
    reg("gdriveSync.resolve", (x?: ChangeNode) => this.resolve(x));
    reg("gdriveSync.pushPath", (x?: ChangeNode | vscode.Uri) => this.runPath("push", x));
    reg("gdriveSync.pullPath", (x?: ChangeNode | vscode.Uri) => this.runPath("pull", x));
    reg("gdriveSync.openInDrive", (x?: ChangeNode | vscode.Uri) => this.openInDrive(x));
    reg("gdriveSync.toggleAutoSync", () => this.toggleAutoSync());
    reg("gdriveSync.createIgnoreFile", () => this.createIgnoreFile());
    reg("gdriveSync.doctor", () => this.doctor());
    reg("gdriveSync.showOutput", () => this.log.show());

    this.disposables.push(
      this.log,
      this.status,
      vscode.window.registerTreeDataProvider("gdriveSync.changes", this.tree),
      vscode.workspace.onDidSaveTextDocument((d) => this.onLocalChange(d.uri)),
      vscode.workspace.onDidCreateFiles((e) => e.files.forEach((u) => this.onLocalChange(u))),
      vscode.workspace.onDidDeleteFiles((e) => e.files.forEach((u) => this.onLocalChange(u))),
      vscode.workspace.onDidRenameFiles((e) => e.files.forEach((f) => this.onLocalChange(f.newUri))),
      vscode.workspace.onDidChangeWorkspaceFolders(() => this.refresh()),
      vscode.workspace.onDidChangeConfiguration((e) => {
        if (e.affectsConfiguration("gdriveSync")) {
          this.setupPolling();
          this.render();
        }
      })
    );
    // Linking/unlinking a folder from a terminal should update the UI too.
    const stateWatcher = vscode.workspace.createFileSystemWatcher(`**/${STATE_FILE}`, false, true, false);
    stateWatcher.onDidCreate(() => this.refresh());
    stateWatcher.onDidDelete(() => this.refresh());
    this.disposables.push(stateWatcher);

    this.status.command = "gdriveSync.menu";
    this.setupPolling();
    void this.refresh();
  }

  dispose(): void {
    if (this.pollTimer) clearInterval(this.pollTimer);
    this.pendingAuto.forEach((t) => clearTimeout(t));
    this.disposables.forEach((d) => d.dispose());
  }

  // ---------- helpers ----------

  private linkedFolders(): vscode.WorkspaceFolder[] {
    return (vscode.workspace.workspaceFolders ?? []).filter(
      (f) => f.uri.scheme === "file" && fs.existsSync(path.join(f.uri.fsPath, STATE_FILE))
    );
  }

  private async guard(fn: () => unknown): Promise<void> {
    try {
      await fn();
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      this.log.appendLine(`ERROR: ${msg}`);
      const actions = e instanceof CliNotFoundError ? ["Open Settings", "Show Log"] : ["Show Log"];
      const pick = await vscode.window.showErrorMessage(`GDrive Sync: ${msg}`, ...actions);
      if (pick === "Show Log") this.log.show();
      if (pick === "Open Settings") void vscode.commands.executeCommand("workbench.action.openSettings", "gdriveSync.cliPath");
    }
  }

  /** Maps a tree node / explorer URI to its workspace folder and relative path. */
  private locate(x?: ChangeNode | vscode.Uri): { folder: vscode.WorkspaceFolder; rel: string } | undefined {
    if (x instanceof ChangeNode) {
      return { folder: x.folder, rel: x.action.path };
    }
    const uri = x ?? vscode.window.activeTextEditor?.document.uri;
    if (!uri) return undefined;
    const folder = vscode.workspace.getWorkspaceFolder(uri);
    if (!folder) return undefined;
    const rel = relativeTo(folder.uri.fsPath, uri.fsPath, path.sep);
    return rel === undefined ? undefined : { folder, rel };
  }

  private async pickLinkedFolder(): Promise<vscode.WorkspaceFolder | undefined> {
    const linked = this.linkedFolders();
    if (linked.length <= 1) return linked[0];
    return vscode.window.showWorkspaceFolderPick({ placeHolder: "Which linked folder?" });
  }

  /** Serialises runs per folder; a run requested while one is active waits for it. */
  private exclusive<T>(folder: vscode.WorkspaceFolder, fn: () => Promise<T>): Promise<T> {
    const key = folder.uri.toString();
    const prev = this.running.get(key) ?? Promise.resolve();
    const next = prev.catch(() => undefined).then(fn);
    this.running.set(key, next);
    void next.finally(() => {
      if (this.running.get(key) === next) this.running.delete(key);
    });
    return next;
  }

  private handleAuthUrl(e: CliEvent): void {
    if (e.type === "auth_url") {
      void vscode.window
        .showInformationMessage("Sign in to Google Drive in your browser. If no browser window opened, click Open.", "Open", "Copy URL")
        .then((pick) => {
          if (pick === "Open") void vscode.env.openExternal(vscode.Uri.parse(e.url));
          if (pick === "Copy URL") void vscode.env.clipboard.writeText(e.url);
        });
    }
  }

  private async needsSetup(r: CliResult): Promise<boolean> {
    if (r.code !== EXIT.setupNeeded) return false;
    const msg = r.error ?? "Setup needed.";
    const notSignedIn = /not signed in|OAuth client/i.test(msg);
    const pick = await vscode.window.showWarningMessage(`GDrive Sync: ${msg}`, notSignedIn ? "Sign In" : "Link Folder");
    if (pick === "Sign In") void vscode.commands.executeCommand("gdriveSync.signIn");
    if (pick === "Link Folder") void vscode.commands.executeCommand("gdriveSync.init");
    return true;
  }

  // ---------- status bar & tree ----------

  private render(): void {
    const linked = this.linkedFolders().length > 0;
    void vscode.commands.executeCommand("setContext", "gdriveSync.initialised", linked);
    if (!linked) {
      this.status.hide();
      return;
    }
    const auto = cfg<boolean>("syncOnSave") ? " (auto)" : "";
    if (this.busy > 0) {
      this.status.text = "$(sync~spin) GDrive";
      this.status.tooltip = "GDrive Sync: syncing…";
      this.status.backgroundColor = undefined;
    } else if (this.lastError) {
      this.status.text = "$(error) GDrive";
      this.status.tooltip = `GDrive Sync: ${this.lastError}`;
      this.status.backgroundColor = new vscode.ThemeColor("statusBarItem.errorBackground");
    } else if (this.tree.conflictCount > 0) {
      this.status.text = `$(warning) GDrive ${this.tree.conflictCount}`;
      this.status.tooltip = `GDrive Sync: ${this.tree.conflictCount} conflict(s) need attention`;
      this.status.backgroundColor = new vscode.ThemeColor("statusBarItem.warningBackground");
    } else if (this.tree.pendingCount > 0) {
      this.status.text = `$(cloud) GDrive ${this.tree.pendingCount}${auto}`;
      this.status.tooltip = `GDrive Sync: ${this.tree.pendingCount} pending change(s) — click for actions`;
      this.status.backgroundColor = undefined;
    } else {
      this.status.text = `$(check) GDrive${auto}`;
      this.status.tooltip = "GDrive Sync: up to date — click for actions";
      this.status.backgroundColor = undefined;
    }
    this.status.show();
  }

  private async refresh(): Promise<void> {
    this.render();
    const folders = this.linkedFolders();
    const statuses: FolderStatus[] = [];
    for (const folder of folders) {
      try {
        const r = await this.cli.run(["status", folder.uri.fsPath], folder.uri.fsPath);
        const st = r.events.find((e) => e.type === "status");
        if (st && st.type === "status") {
          statuses.push({ folder, actions: st.actions, lastSync: st.last_sync });
        } else {
          statuses.push({ folder, actions: [], lastSync: null, error: r.error ?? "status failed" });
        }
      } catch (e) {
        statuses.push({ folder, actions: [], lastSync: null, error: e instanceof Error ? e.message : String(e) });
      }
    }
    this.lastError = statuses.find((s) => s.error)?.error;
    this.tree.update(statuses);
    this.render();
  }

  private async menu(): Promise<void> {
    const autoOn = cfg<boolean>("syncOnSave");
    const items: (vscode.QuickPickItem & { cmd: string })[] = [
      { label: "$(sync) Sync now", description: "two-way", cmd: "gdriveSync.sync" },
      { label: "$(cloud-upload) Push", description: "local → Drive", cmd: "gdriveSync.push" },
      { label: "$(cloud-download) Pull", description: "Drive → local", cmd: "gdriveSync.pull" },
      { label: "$(eye) Preview (dry run)", cmd: "gdriveSync.dryRun" },
      { label: "$(link-external) Open folder in Google Drive", cmd: "gdriveSync.openInDrive" },
      { label: `$(${autoOn ? "debug-pause" : "play"}) ${autoOn ? "Disable" : "Enable"} sync on save`, cmd: "gdriveSync.toggleAutoSync" },
      { label: "$(output) Show log", cmd: "gdriveSync.showOutput" }
    ];
    const pick = await vscode.window.showQuickPick(items, { placeHolder: "GDrive Sync" });
    if (pick) await vscode.commands.executeCommand(pick.cmd);
  }

  // ---------- commands ----------

  private async signIn(): Promise<void> {
    const doctor = await this.cli.run(["doctor"], undefined);
    const d = doctor.events.find((e) => e.type === "doctor") as { client_credentials?: string } | undefined;
    const args = ["auth", "login"];
    if (d?.client_credentials !== "found") {
      const choice = await vscode.window.showInformationMessage(
        "GDrive Sync needs a Google OAuth client (a client_secret_….json file from Google Cloud console). Select the file?",
        { modal: true },
        "Select client_secret.json",
        "Open Setup Guide"
      );
      if (choice === "Open Setup Guide") {
        void vscode.env.openExternal(vscode.Uri.parse("https://github.com/adam-podkowinski/gdrive-sync/blob/master/docs/google-cloud-setup.md"));
        return;
      }
      if (choice !== "Select client_secret.json") return;
      const file = await vscode.window.showOpenDialog({ canSelectMany: false, filters: { "OAuth client JSON": ["json"] }, title: "Select the OAuth client secret JSON" });
      if (!file?.length) return;
      args.push("--client-secret-file", file[0].fsPath);
    }
    const r = await vscode.window.withProgress(
      { location: vscode.ProgressLocation.Notification, title: "GDrive Sync: waiting for Google sign-in…", cancellable: true },
      (_p, token) => this.cli.run(args, undefined, (e) => this.handleAuthUrl(e), token)
    );
    const ok = r.events.find((e) => e.type === "signed_in");
    if (ok && ok.type === "signed_in") {
      void vscode.window.showInformationMessage(`GDrive Sync: signed in as ${ok.account}.`);
      if (this.linkedFolders().length === 0 && vscode.workspace.workspaceFolders?.length) {
        const link = await vscode.window.showInformationMessage("Link this workspace to a Google Drive folder now?", "Link Folder");
        if (link) await this.init();
      }
      await this.refresh();
    } else if (r.error) {
      throw new Error(r.error);
    }
  }

  private async signOut(): Promise<void> {
    await this.cli.run(["auth", "logout"], undefined);
    void vscode.window.showInformationMessage("GDrive Sync: signed out.");
  }

  private async init(): Promise<void> {
    const folders = (vscode.workspace.workspaceFolders ?? []).filter((f) => f.uri.scheme === "file");
    if (folders.length === 0) {
      void vscode.window.showWarningMessage("Open a folder first, then link it to Google Drive.");
      return;
    }
    const folder = folders.length === 1 ? folders[0] : await vscode.window.showWorkspaceFolderPick({ placeHolder: "Folder to link to Google Drive" });
    if (!folder) return;
    const how = await vscode.window.showQuickPick(
      [
        { label: `Create/use "GDrive Sync/${folder.name}"`, id: "default" },
        { label: "Choose a different folder name…", id: "name" },
        { label: "Use an existing Drive folder (paste its URL or id)…", id: "id" }
      ],
      { placeHolder: `Where in Google Drive should "${folder.name}" be synced?` }
    );
    if (!how) return;
    const args = ["init", folder.uri.fsPath];
    if (how.id === "name") {
      const name = await vscode.window.showInputBox({ prompt: 'Folder name (created under "GDrive Sync" in My Drive)', value: folder.name });
      if (!name) return;
      args.push("--name", name);
    } else if (how.id === "id") {
      const input = await vscode.window.showInputBox({ prompt: "Drive folder URL or id", placeHolder: "https://drive.google.com/drive/folders/…" });
      if (!input) return;
      const id = input.match(/folders\/([\w-]+)/)?.[1] ?? input.trim();
      args.push("--folder-id", id);
    }
    const r = await this.cli.run(args, folder.uri.fsPath);
    if (await this.needsSetup(r)) return;
    const ok = r.events.find((e) => e.type === "initialised");
    if (!ok || ok.type !== "initialised") throw new Error(r.error ?? "init failed");
    const pick = await vscode.window.showInformationMessage(
      `"${folder.name}" is linked to Google Drive. Tip: add a .gdriveignore for build output. Preview the first sync?`,
      "Preview",
      "Sync Now",
      "Create .gdriveignore"
    );
    await this.refresh();
    if (pick === "Preview") await this.runAll("sync", { dryRun: true });
    if (pick === "Sync Now") await this.runAll("sync");
    if (pick === "Create .gdriveignore") await this.createIgnoreFile();
  }

  private async runAll(mode: Mode, opts: RunOptions = {}): Promise<void> {
    const folders = this.linkedFolders();
    if (folders.length === 0) {
      const pick = await vscode.window.showWarningMessage("No folder in this workspace is linked to Google Drive yet.", "Link Folder");
      if (pick) await this.init();
      return;
    }
    for (const f of folders) {
      await this.runSync(f, mode, opts);
    }
  }

  private async runSync(folder: vscode.WorkspaceFolder, mode: Mode, opts: RunOptions): Promise<Summary | undefined> {
    return this.exclusive(folder, async () => {
      const args = [mode, folder.uri.fsPath, "--on-conflict", opts.conflict ?? cfg<string>("conflictPolicy")];
      if (opts.dryRun) args.push("--dry-run");
      if (!cfg<boolean>("propagateDeletes")) args.push("--no-delete");
      for (const p of opts.only ?? []) args.push("--only", p);

      this.busy++;
      this.render();
      let r: CliResult;
      try {
        const work = (progress?: vscode.Progress<{ message?: string }>, token?: vscode.CancellationToken) =>
          this.cli.run(
            args,
            folder.uri.fsPath,
            (e) => {
              if (e.type === "action_started") progress?.report({ message: e.action.path });
              if (e.type === "warning" && !opts.silent) void vscode.window.showWarningMessage(`GDrive Sync: ${e.message}`);
            },
            token
          );
        r = opts.silent
          ? await work()
          : await vscode.window.withProgress(
              { location: vscode.ProgressLocation.Notification, title: `GDrive Sync: ${opts.dryRun ? "previewing" : mode + "ing"} ${folder.name}`, cancellable: true },
              (p, t) => work(p, t)
            );
      } finally {
        this.busy--;
      }

      if (r.code === EXIT.setupNeeded) {
        this.lastError = r.error;
        // Not awaited: an open prompt must not block later runs. Automatic runs only log.
        if (!opts.silent) void this.needsSetup(r);
        this.render();
        return undefined;
      }
      const fin = r.events.find((e) => e.type === "finished");
      const summary = fin && fin.type === "finished" ? fin.summary : undefined;
      this.lastError = summary ? undefined : r.error ?? `exit code ${r.code}`;

      if (!summary) {
        if (!opts.silent) throw new Error(r.error ?? "sync failed — see the log");
      } else {
        const failures = r.events.filter((e) => e.type === "action_failed");
        if (summary.conflicts.length > 0 && !opts.silent) {
          void vscode.window
            .showWarningMessage(`GDrive Sync: ${summary.conflicts.length} file(s) changed both locally and in Drive.`, "Review Conflicts")
            .then((p) => p && vscode.commands.executeCommand("gdriveSync.changes.focus"));
        }
        if (failures.length > 0) {
          void vscode.window.showErrorMessage(`GDrive Sync: ${failures.length} item(s) failed.`, "Show Log").then((p) => p && this.log.show());
        }
        if (opts.dryRun) {
          const planned = r.events.find((e) => e.type === "planned");
          if (planned && planned.type === "planned" && planned.actions.length) this.log.show(true);
        }
        if (!opts.silent && cfg<boolean>("showNotifications") && !summary.conflicts.length && !failures.length) {
          void vscode.window.showInformationMessage(`GDrive Sync (${folder.name}): ${summaryText(summary)}.`);
        }
      }
      return summary;
    }).finally(() => this.refresh());
  }

  private async runPath(mode: Mode, x?: ChangeNode | vscode.Uri): Promise<void> {
    const loc = this.locate(x);
    if (!loc || !this.linkedFolders().some((f) => f.uri.toString() === loc.folder.uri.toString())) {
      void vscode.window.showWarningMessage("That file is not inside a folder linked to Google Drive.");
      return;
    }
    // Conflicts follow the configured policy; overwriting needs an explicit Resolve.
    await this.runSync(loc.folder, mode, { only: loc.rel ? [loc.rel] : [] });
  }

  private async compare(x?: ChangeNode | vscode.Uri): Promise<void> {
    const loc = this.locate(x);
    if (!loc || !loc.rel) return;
    const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "gdrive-sync-"));
    const out = path.join(tmpDir, path.posix.basename(loc.rel));
    const r = await vscode.window.withProgress({ location: vscode.ProgressLocation.Window, title: "Fetching Drive version…" }, () =>
      this.cli.run(["fetch", loc.rel, "--output", out, "--dir", loc.folder.uri.fsPath], loc.folder.uri.fsPath)
    );
    if (await this.needsSetup(r)) return;
    if (!r.events.some((e) => e.type === "fetched")) throw new Error(r.error ?? "could not fetch the Drive version");
    const local = vscode.Uri.joinPath(loc.folder.uri, ...loc.rel.split("/"));
    const remote = vscode.Uri.file(out);
    const left = fs.existsSync(local.fsPath) ? local : vscode.Uri.parse("untitled:(deleted locally)");
    await vscode.commands.executeCommand("vscode.diff", remote, left, `${path.posix.basename(loc.rel)} (Google Drive ↔ Local)`);
  }

  private async resolve(x?: ChangeNode): Promise<void> {
    const loc = this.locate(x);
    if (!loc) return;
    const pick = await vscode.window.showQuickPick(
      [
        { label: "$(diff) Compare first", id: "compare" },
        { label: "$(cloud-upload) Keep local version", description: "overwrite Drive", id: "local" },
        { label: "$(cloud-download) Keep Drive version", description: "overwrite local file", id: "remote" },
        { label: "$(files) Keep both", description: 'save Drive version as "… (conflict …)"', id: "both" }
      ],
      { placeHolder: `Resolve conflict: ${loc.rel}` }
    );
    if (!pick) return;
    if (pick.id === "compare") return this.compare(x);
    await this.runSync(loc.folder, "sync", { only: [loc.rel], conflict: pick.id });
  }

  private async openInDrive(x?: ChangeNode | vscode.Uri): Promise<void> {
    const loc = this.locate(x);
    const folder = loc?.folder ?? (await this.pickLinkedFolder());
    if (!folder) return;
    const r = await this.cli.run(["open", loc?.rel ?? "", "--dir", folder.uri.fsPath, "--print"], folder.uri.fsPath);
    const url = r.events.find((e) => e.type === "url");
    if (url && url.type === "url") {
      await vscode.env.openExternal(vscode.Uri.parse(url.url));
    } else {
      throw new Error(r.error ?? "no Drive link available");
    }
  }

  private async toggleAutoSync(): Promise<void> {
    const conf = vscode.workspace.getConfiguration("gdriveSync");
    const next = !conf.get<boolean>("syncOnSave");
    const target = vscode.workspace.workspaceFolders ? vscode.ConfigurationTarget.Workspace : vscode.ConfigurationTarget.Global;
    await conf.update("syncOnSave", next, target);
    void vscode.window.showInformationMessage(`GDrive Sync: sync on save ${next ? "enabled" : "disabled"} (${cfg<string>("syncOnSaveMode")} mode).`);
    this.render();
  }

  private async createIgnoreFile(): Promise<void> {
    const folder = await this.pickLinkedFolder();
    if (!folder) return;
    const file = path.join(folder.uri.fsPath, ".gdriveignore");
    if (!fs.existsSync(file)) {
      const r = await this.cli.run(["ignore", "init", folder.uri.fsPath], folder.uri.fsPath);
      if (r.code !== 0) throw new Error(r.error ?? "could not create .gdriveignore");
    }
    await vscode.window.showTextDocument(vscode.Uri.file(file));
  }

  private async doctor(): Promise<void> {
    const folder = (await this.pickLinkedFolder()) ?? vscode.workspace.workspaceFolders?.[0];
    const r = await this.cli.run(["doctor", folder?.uri.fsPath ?? "."], folder?.uri.fsPath);
    const d = r.events.find((e) => e.type === "doctor") as Record<string, unknown> | undefined;
    if (!d) throw new Error(r.error ?? "doctor failed");
    const lines = [
      `CLI version: ${d.version}`,
      `OAuth client: ${d.client_credentials}`,
      `Signed in: ${d.account ?? "no"}`,
      `Linked folder: ${d.sync_root ?? "none"}`,
      `Config dir: ${d.config_dir}`
    ];
    this.log.appendLine(lines.join("\n"));
    void vscode.window.showInformationMessage(lines.join(" · "), "Show Log").then((p) => p && this.log.show());
  }

  // ---------- automation ----------

  private onLocalChange(uri: vscode.Uri): void {
    if (!cfg<boolean>("syncOnSave") || uri.scheme !== "file") return;
    const folder = vscode.workspace.getWorkspaceFolder(uri);
    if (!folder || !this.linkedFolders().some((f) => f.uri.toString() === folder.uri.toString())) return;
    const rel = relativeTo(folder.uri.fsPath, uri.fsPath, path.sep) ?? "";
    if (rel.startsWith(".gdrive-sync") || rel.split("/").includes(".git")) return;

    const key = folder.uri.toString();
    const prev = this.pendingAuto.get(key);
    if (prev) clearTimeout(prev);
    this.pendingAuto.set(
      key,
      setTimeout(() => {
        this.pendingAuto.delete(key);
        void this.runSync(folder, cfg<Mode>("syncOnSaveMode"), { silent: true }).catch((e) => this.log.appendLine(`auto-sync: ${e}`));
      }, Math.max(250, cfg<number>("debounceMs")))
    );
  }

  private setupPolling(): void {
    if (this.pollTimer) clearInterval(this.pollTimer);
    this.pollTimer = undefined;
    const secs = cfg<number>("pollIntervalSeconds");
    if (secs > 0) {
      this.pollTimer = setInterval(() => {
        for (const f of this.linkedFolders()) {
          void this.runSync(f, "pull", { silent: true }).catch((e) => this.log.appendLine(`poll: ${e}`));
        }
      }, Math.max(15, secs) * 1000);
    }
  }
}
