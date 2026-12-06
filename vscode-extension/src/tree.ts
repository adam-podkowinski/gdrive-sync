import * as path from "path";
import * as vscode from "vscode";
import { Action, describeKind, Direction, directionOf } from "./protocol";

export interface FolderStatus {
  folder: vscode.WorkspaceFolder;
  actions: Action[];
  lastSync: string | null;
  error?: string;
}

type Node = FolderNode | GroupNode | ChangeNode | MessageNode;

class FolderNode extends vscode.TreeItem {
  constructor(public readonly status: FolderStatus) {
    super(status.folder.name, vscode.TreeItemCollapsibleState.Expanded);
    this.iconPath = new vscode.ThemeIcon("root-folder");
    this.description = status.lastSync ? `synced ${timeAgo(status.lastSync)}` : "never synced";
    this.contextValue = "folder";
  }
}

const GROUPS: Record<Direction, { label: string; icon: string }> = {
  conflict: { label: "Conflicts", icon: "warning" },
  outgoing: { label: "Outgoing (local → Drive)", icon: "cloud-upload" },
  incoming: { label: "Incoming (Drive → local)", icon: "cloud-download" }
};

class GroupNode extends vscode.TreeItem {
  constructor(public readonly status: FolderStatus, public readonly direction: Direction, public readonly actions: Action[]) {
    super(GROUPS[direction].label, vscode.TreeItemCollapsibleState.Expanded);
    this.iconPath = new vscode.ThemeIcon(GROUPS[direction].icon, direction === "conflict" ? new vscode.ThemeColor("problemsWarningIcon.foreground") : undefined);
    this.description = String(actions.length);
    this.contextValue = "group";
  }
}

export class ChangeNode extends vscode.TreeItem {
  constructor(public readonly folder: vscode.WorkspaceFolder, public readonly action: Action) {
    super(path.posix.basename(action.path), vscode.TreeItemCollapsibleState.None);
    const dir = path.posix.dirname(action.path);
    this.description = `${dir === "." ? "" : dir + " · "}${describeKind(action.kind)}`;
    this.tooltip = `${action.path}\n${action.detail ?? describeKind(action.kind)}`;
    const uri = vscode.Uri.joinPath(folder.uri, ...action.path.split("/"));
    this.resourceUri = uri;
    this.contextValue = action.kind === "conflict" ? "conflict" : action.kind;
    if (action.kind === "conflict" || action.kind === "update" || action.kind === "download") {
      this.command = { command: "gdriveSync.compare", title: "Compare with Drive", arguments: [this] };
    } else if (action.kind !== "delete_local" && action.kind !== "trash_remote" && !action.kind.includes("folder")) {
      this.command = { command: "vscode.open", title: "Open", arguments: [uri] };
    }
    if (action.kind === "trash_remote" || action.kind === "delete_local") {
      this.iconPath = new vscode.ThemeIcon("trash");
    }
  }
}

class MessageNode extends vscode.TreeItem {
  constructor(label: string, icon = "info") {
    super(label, vscode.TreeItemCollapsibleState.None);
    this.iconPath = new vscode.ThemeIcon(icon);
  }
}

export class ChangesProvider implements vscode.TreeDataProvider<Node> {
  private readonly emitter = new vscode.EventEmitter<Node | undefined>();
  readonly onDidChangeTreeData = this.emitter.event;
  private statuses: FolderStatus[] = [];

  update(statuses: FolderStatus[]): void {
    this.statuses = statuses;
    this.emitter.fire(undefined);
  }

  get pendingCount(): number {
    return this.statuses.reduce((n, s) => n + s.actions.length, 0);
  }

  get conflictCount(): number {
    return this.statuses.reduce((n, s) => n + s.actions.filter((a) => a.kind === "conflict").length, 0);
  }

  getTreeItem(n: Node): vscode.TreeItem {
    return n;
  }

  getChildren(n?: Node): Node[] {
    if (!n) {
      const withContent = this.statuses.filter((s) => s.actions.length > 0 || s.error);
      if (withContent.length === 0) {
        return []; // the welcome view ("Everything is in sync") shows instead
      }
      if (this.statuses.length === 1) {
        return this.folderChildren(this.statuses[0]);
      }
      return withContent.map((s) => new FolderNode(s));
    }
    if (n instanceof FolderNode) {
      return this.folderChildren(n.status);
    }
    if (n instanceof GroupNode) {
      return n.actions.map((a) => new ChangeNode(n.status.folder, a));
    }
    return [];
  }

  private folderChildren(s: FolderStatus): Node[] {
    if (s.error) {
      return [new MessageNode(s.error, "error")];
    }
    const order: Direction[] = ["conflict", "outgoing", "incoming"];
    return order
      .map((d) => new GroupNode(s, d, s.actions.filter((a) => directionOf(a.kind) === d)))
      .filter((g) => g.actions.length > 0);
  }
}

export function timeAgo(iso: string): string {
  const secs = Math.max(0, (Date.now() - Date.parse(iso)) / 1000);
  if (secs < 60) return "just now";
  if (secs < 3600) return `${Math.floor(secs / 60)} min ago`;
  if (secs < 86400) return `${Math.floor(secs / 3600)} h ago`;
  return `${Math.floor(secs / 86400)} d ago`;
}
