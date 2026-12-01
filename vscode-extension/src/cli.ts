import { spawn } from "child_process";
import * as vscode from "vscode";
import { CliEvent, LineParser } from "./protocol";

export interface CliResult {
  code: number;
  events: CliEvent[];
  error?: string;
}

export class CliNotFoundError extends Error {}

export class Cli {
  constructor(private readonly log: vscode.OutputChannel) {}

  private get path(): string {
    return vscode.workspace.getConfiguration("gdriveSync").get<string>("cliPath") || "gdrive-sync";
  }

  /** Runs `gdrive-sync --json <args>` and streams parsed events to `onEvent`. */
  run(args: string[], cwd: string | undefined, onEvent?: (e: CliEvent) => void, token?: vscode.CancellationToken): Promise<CliResult> {
    const full = ["--json", ...args];
    this.log.appendLine(`$ ${this.path} ${full.join(" ")}${cwd ? `   (in ${cwd})` : ""}`);
    return new Promise((resolve, reject) => {
      const child = spawn(this.path, full, { cwd, env: process.env, windowsHide: true });
      const events: CliEvent[] = [];
      let error: string | undefined;
      const parser = new LineParser(
        (e) => {
          events.push(e);
          if (e.type === "error") {
            error = e.message;
          }
          this.log.appendLine(`  ${JSON.stringify(e)}`);
          onEvent?.(e);
        },
        (text) => this.log.appendLine(`  ${text}`)
      );
      child.stdout.setEncoding("utf8").on("data", (d: string) => parser.push(d));
      child.stderr.setEncoding("utf8").on("data", (d: string) => this.log.append(d));
      token?.onCancellationRequested(() => child.kill());
      child.on("error", (err: NodeJS.ErrnoException) => {
        if (err.code === "ENOENT") {
          reject(
            new CliNotFoundError(
              `The gdrive-sync CLI was not found ("${this.path}"). Install it with "cargo install --path crates/cli" from the gdrive-sync repository, or set "gdriveSync.cliPath".`
            )
          );
        } else {
          reject(err);
        }
      });
      child.on("close", (code) => {
        parser.end();
        this.log.appendLine(`  → exit ${code}`);
        resolve({ code: code ?? 1, events, error });
      });
    });
  }
}
