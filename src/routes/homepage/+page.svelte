<script lang="ts">
    import { invoke } from "@tauri-apps/api/tauri";
    import { listen } from "@tauri-apps/api/event";
    import { open as openDialog } from "@tauri-apps/api/dialog";
    import { open as openUrl } from "@tauri-apps/api/shell";
    import { onDestroy } from "svelte";
    import { dirToSync, user } from "../../stores/gdrive";

    type Action = { kind: string; path: string; detail?: string };
    type Summary = {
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
    };
    type FolderInfo = { linked: boolean; url?: string; last_sync?: string; pending: Action[] };

    let mode: "sync" | "push" | "pull" = "sync";
    let onConflict: "skip" | "local" | "remote" | "both" = "skip";
    let dryRun = false;
    let running = false;
    let error = "";
    let log: string[] = [];
    let summary: Summary | undefined;
    let info: FolderInfo | undefined;

    const arrows: Record<string, string> = {
        create_remote_folder: "↑ mkdir",
        upload: "↑ new",
        update: "↑ update",
        trash_remote: "↑ trash",
        create_local_folder: "↓ mkdir",
        download: "↓ get",
        delete_local: "↓ remove",
        save_conflict_copy: "↓ copy",
        conflict: "! conflict"
    };

    const unlisten = listen<any>("sync-event", ({ payload: e }) => {
        if (e.type === "action_done") log = [...log, `${arrows[e.action.kind] ?? e.action.kind}  ${e.action.path}`];
        if (e.type === "action_failed") log = [...log, `FAILED ${e.action.path}: ${e.error}`];
        if (e.type === "warning") log = [...log, `warning: ${e.message}`];
    });
    onDestroy(() => unlisten.then((f) => f()));

    const pickDir = async () => {
        const d = await openDialog({ directory: true, multiple: false });
        if (typeof d === "string") $dirToSync = d;
    };

    const refresh = async () => {
        if (!$dirToSync) return;
        try {
            info = await invoke<FolderInfo>("folder_info", { path: $dirToSync });
        } catch (e) {
            error = String(e);
        }
    };
    $: $dirToSync, (info = undefined), refresh();

    const syncDirectory = async () => {
        running = true;
        error = "";
        log = [];
        summary = undefined;
        try {
            summary = await invoke<Summary>("sync_dir", { path: $dirToSync, mode, dryRun, onConflict });
        } catch (e) {
            error = String(e);
        } finally {
            running = false;
            refresh();
        }
    };

    const signOut = async () => {
        await invoke("sign_out");
        $user = undefined;
    };
</script>

<div class="flex justify-between items-baseline mb-8">
    <h1 class="text-3xl font-extrabold">GDrive Sync</h1>
    <p class="text-sm">Signed in as <b>{$user}</b> · <button class="underline" on:click={signOut}>sign out</button></p>
</div>

<form on:submit|preventDefault={syncDirectory} class="flex flex-col gap-4 bg-slate-900 p-4">
    <div class="flex gap-2 items-center">
        <input
            type="text"
            bind:value={$dirToSync}
            required={true}
            placeholder="/path/to/folder"
            class="flex-1 p-1 bg-blue-200 text-black focus:ring-4 focus:outline-none ring-blue-500"
        />
        <button type="button" on:click={pickDir} class="px-4 py-1 bg-slate-700 hover:bg-slate-600">Browse…</button>
    </div>

    {#if info}
        <p class="text-sm">
            {#if info.linked}
                Linked · last sync {info.last_sync ? new Date(info.last_sync).toLocaleString() : "never"} ·
                {info.pending.length} pending change(s)
                {#if info.url}· <button type="button" class="underline" on:click={() => info?.url && openUrl(info.url)}>open in Drive</button>{/if}
            {:else}
                Not linked yet — the first sync creates <code>GDrive Sync/&lt;folder name&gt;</code> in your Drive.
            {/if}
        </p>
    {/if}

    <div class="flex flex-wrap gap-6">
        <label>Direction
            <select bind:value={mode} class="ml-1 bg-slate-800 p-1">
                <option value="sync">Two-way</option>
                <option value="push">Push (local → Drive)</option>
                <option value="pull">Pull (Drive → local)</option>
            </select>
        </label>
        <label>Conflicts
            <select bind:value={onConflict} class="ml-1 bg-slate-800 p-1">
                <option value="skip">Leave alone & report</option>
                <option value="local">Local wins</option>
                <option value="remote">Drive wins</option>
                <option value="both">Keep both</option>
            </select>
        </label>
        <label><input type="checkbox" bind:checked={dryRun} /> Preview only (dry run)</label>
    </div>

    <button type="submit" disabled={running} class="self-start px-6 py-2 bg-blue-500 text-black font-bold hover:bg-blue-600 disabled:opacity-50">
        {running ? "Syncing…" : dryRun ? "PREVIEW" : "SYNC"}
    </button>
</form>

{#if error}
    <p class="mt-4 bg-red-900 text-red-100 p-2">{error}</p>
{/if}

{#if summary}
    <div class="mt-4 bg-slate-900 p-4">
        <p class="font-bold">
            {summary.dry_run ? "Would do" : "Done"}: {summary.uploaded + summary.updated} up, {summary.downloaded} down,
            {summary.folders_created} folders, {summary.trashed_remote + summary.deleted_local} deleted{summary.failed
                ? `, ${summary.failed} failed`
                : ""}
        </p>
        {#if summary.conflicts.length}
            <p class="text-yellow-300 mt-1">
                {summary.conflicts.length} conflict(s) left untouched — pick a conflict policy above and sync again.
            </p>
        {/if}
    </div>
{/if}

{#if log.length || (info?.pending.length && !running)}
    <pre class="mt-4 bg-black/40 p-3 text-xs max-h-72 overflow-auto">{(log.length ? log : (info?.pending ?? []).map((a) => `${arrows[a.kind] ?? a.kind}  ${a.path}`)).join("\n")}</pre>
{/if}
