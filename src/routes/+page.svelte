<script lang="ts">
    import { invoke } from "@tauri-apps/api/tauri";
    import { listen } from "@tauri-apps/api/event";
    import { open as openDialog } from "@tauri-apps/api/dialog";
    import { open as openUrl } from "@tauri-apps/api/shell";
    import { onDestroy } from "svelte";
    import { clientId, clientSecret, clientSecretFile, user } from "../stores/gdrive.js";

    invoke<string>("check_cache")
        .then((email) => {
            if (email) $user = email;
        })
        .catch(() => {});

    let loading = false;
    let error = "";
    let authUrl = "";

    const unlisten = listen<string>("auth-url", (e) => (authUrl = e.payload));
    onDestroy(() => unlisten.then((f) => f()));

    const pickSecretFile = async () => {
        const f = await openDialog({ multiple: false, filters: [{ name: "OAuth client JSON", extensions: ["json"] }] });
        if (typeof f === "string") $clientSecretFile = f;
    };

    const signIn = async () => {
        loading = true;
        error = "";
        try {
            $user = await invoke<string>("sign_in", {
                clientId: $clientId || undefined,
                clientSecret: $clientSecret || undefined,
                clientSecretFile: $clientSecretFile || undefined
            });
        } catch (e) {
            error = String(e);
        } finally {
            loading = false;
            authUrl = "";
        }
    };
</script>

<h1 class="font-bold text-2xl">Welcome!</h1>
<div class="mb-8 mt-2 space-y-2">
    <p>
        GDrive Sync needs a Google OAuth client of type <b>Desktop app</b>. Create one for free in Google Cloud console
        and download its JSON file. Step-by-step guide:
        <button
            class="underline text-blue-300"
            on:click={() => openUrl("https://github.com/adam-podkowinski/gdrive-sync/blob/master/docs/google-cloud-setup.md")}
            >docs/google-cloud-setup.md</button
        >.
    </p>
    <p>
        You can leave everything blank if you set <code>GDRIVE_SYNC_CLIENT_ID</code>/<code>GDRIVE_SYNC_CLIENT_SECRET</code>
        or already imported a client with <code>gdrive-sync auth login --client-secret-file …</code>.
    </p>
    <p class="text-sm opacity-80">
        Tokens are cached in your config folder (e.g. <code>~/.config/gdrive-sync/tokens.json</code>) and shared with the
        CLI and the VS Code extension. Keep that file private.
    </p>
</div>
<form on:submit|preventDefault={signIn} class="flex flex-col gap-4 bg-slate-900 p-4">
    <h2 class="font-bold text-xl">GOOGLE OAUTH</h2>
    <div class="flex items-center gap-2">
        <button type="button" on:click={pickSecretFile} class="px-4 py-1 bg-slate-700 hover:bg-slate-600">
            Choose client_secret.json…
        </button>
        <span class="text-sm truncate">{$clientSecretFile || "no file selected"}</span>
    </div>
    <details>
        <summary class="cursor-pointer">…or paste the client ID and secret</summary>
        <div class="mt-2 flex flex-col gap-2">
            <label>CLIENT ID: <input bind:value={$clientId} class="border-4 border-blue-200 bg-slate-800 p-1 w-full" type="text" /></label>
            <label
                >CLIENT SECRET: <input
                    bind:value={$clientSecret}
                    class="border-4 border-blue-200 bg-slate-800 p-1 w-full"
                    type="password"
                /></label
            >
        </div>
    </details>
    {#if !loading}
        <button type="submit" class="self-start px-8 py-2 my-2 bg-blue-600 font-bold text-white">Sign in with Google</button>
    {:else}
        <p>Waiting for you to approve access in the browser…</p>
        {#if authUrl}
            <p class="text-sm">
                No browser window? <button type="button" class="underline text-blue-300" on:click={() => openUrl(authUrl)}
                    >Open the sign-in page</button
                >
            </p>
        {/if}
    {/if}
    {#if error}
        <p class="bg-red-900 text-red-100 p-2">{error}</p>
    {/if}
</form>
