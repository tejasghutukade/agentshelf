AgentShelf for macOS (Apple Silicon and Intel) and Windows (x64).

**Download:** `AgentShelf-<version>-apple-silicon.dmg` for M1 and later Macs, `AgentShelf-<version>-intel.dmg` for Intel Macs, `AgentShelf-<version>-windows-x64-setup.exe` for Windows.

### First launch: one extra step

AgentShelf isn't code-signed by Apple or Microsoft yet, so the first open shows a warning.

**macOS:** open AgentShelf, click **Done** on the *"AgentShelf" Not Opened* message, then go to **System Settings → Privacy & Security**, click **Open Anyway** and enter your password. If macOS says the app is damaged, run `xattr -dr com.apple.quarantine /Applications/AgentShelf.app` in Terminal.

**Windows:** if your browser warns about the download, choose **Keep**. When SmartScreen says *"Windows protected your PC"*, click **More info**, then **Run anyway**.

Full steps: [Opening AgentShelf the first time](https://github.com/tejasghutukade/agentshelf#opening-agentshelf-the-first-time).

Like AgentShelf? [Buy me a coffee](https://buymeacoffee.com/tejasghutukade) to help pay for Apple and Windows code signing, so these warnings go away.
