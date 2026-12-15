// App updates: GitHub Releases publish a signed latest.json; the Tauri updater
// checks it, verifies the signature against the key built into the app,
// downloads the new version and restarts into it.

import { relaunch } from "@tauri-apps/plugin-process";
import { check, type Update } from "@tauri-apps/plugin-updater";

export type { Update };

/** The newer version on offer, or null when this one is current. */
export async function checkForUpdate(): Promise<Update | null> {
  return check();
}

/** Download and install, reporting 0-100 (null when the size is unknown), then restart. */
export async function installUpdate(update: Update, onProgress: (percent: number | null) => void): Promise<void> {
  let total = 0;
  let done = 0;
  await update.downloadAndInstall((e) => {
    if (e.event === "Started") total = e.data.contentLength ?? 0;
    else if (e.event === "Progress") {
      done += e.data.chunkLength;
      onProgress(total ? Math.min(100, Math.round((done / total) * 100)) : null);
    }
  });
  await relaunch();
}
