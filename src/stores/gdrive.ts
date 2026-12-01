import { goto } from "$app/navigation";
import { derived, writable } from "svelte/store";

export const user = writable<string | undefined>();

const savedDir = typeof localStorage !== "undefined" ? localStorage.getItem("dirToSync") ?? undefined : undefined;
export const dirToSync = writable<string | undefined>(savedDir);
dirToSync.subscribe((d) => {
    try {
        if (d) localStorage.setItem("dirToSync", d);
    } catch {
        /* storage unavailable */
    }
});

user.subscribe(async (user) => {
    if (user) {
        await goto("/homepage");
    } else {
        await goto("/");
    }
});

export const clientId = writable<string>("");
export const clientSecret = writable<string>("");
export const clientSecretFile = writable<string>("");

export const signedIn = derived(user, (u) => u !== undefined);
