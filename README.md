# AgentShelf

**Your documents, searchable by any AI agent, on your Mac.**

Runs on macOS (Apple Silicon and Intel) and Windows (x64).

> [!IMPORTANT]
> AgentShelf isn't code-signed by Apple or Microsoft yet, so macOS and Windows warn you the first time you
> open it. The app is safe to open, and it takes one extra step: see
> [Opening AgentShelf the first time](#opening-agentshelf-the-first-time).
> You can help pay for signing: [buy me a coffee](https://buymeacoffee.com/tejasghutukade).

AgentShelf indexes your PDFs, Word documents, PowerPoint decks, spreadsheets (Excel, OpenDocument, CSV), web
pages, Markdown and text files where they already are, and lets AI agents
(Claude, Cursor, Codex and any other MCP client) search and read them through the Model Context Protocol (MCP).
Agents get back exact passages with the file, page and location of each one, so they can quote and cite
instead of guessing. It handles files far too large for a context window: thousand-page manuals, filings,
contracts, papers.

Everything runs on your computer. Your documents and searches never leave it.

![Searching by meaning: AgentShelf finds NIST SP 800-53's "Review of user privileges" control on page 65 and shows it on the page, with a shelf:// reference an agent can cite](docs/screenshots/search-by-meaning.png)

## What it does

- **Indexes in place.** Link files or folders; nothing is copied. Folders are watched, and changed files are
  re-indexed automatically.
- **Finds the right passage.** Keyword search, exact matches for codes, IDs and quoted phrases, and search by
  meaning with a local embedding model, all combined in one ranking.
- **Gives agents precise tools.** `search`, `read`, `grep`, `outline`, `list_documents` and `verify_quote`.
  Every result carries a `shelf://` reference to an exact span, and `verify_quote` checks a quote before an
  agent cites it.
- **Reads scanned pages.** A local OCR model turns image-only PDF pages into searchable text.
- **Lets you read along.** The desktop app shows each passage in its PDF, highlighted on the page.

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/library.png" alt="The library: every document, its length and how many passages are indexed"></td>
    <td width="50%"><img src="docs/screenshots/exact-match.png" alt="Exact match: the control ID AC-2(3) found in 11 ms, in a table on page 456"></td>
  </tr>
  <tr>
    <td>Your library, indexed in place.</td>
    <td>Exact match for codes and IDs, like the control <code>AC-2(3)</code>.</td>
  </tr>
</table>

The screenshots show a demo library of public documents: NIST SP 800-53, 800-61, 800-207 and the Cybersecurity
Framework, the NASA Systems Engineering Handbook, and IETF RFCs 8446, 9110 and 9293.

## Install

### macOS

1. Download the DMG for your Mac from [Releases](https://github.com/tejasghutukade/agentshelf/releases):
   `AgentShelf-<version>-apple-silicon.dmg` (M1 and later) or `AgentShelf-<version>-intel.dmg`.
2. Open the DMG and drag **AgentShelf** into **Applications**.
3. Open AgentShelf. The first time, macOS blocks it: follow
   [Opening AgentShelf the first time](#opening-agentshelf-the-first-time).

### Windows (x64)

1. Download `AgentShelf-<version>-windows-x64-setup.exe` from
   [Releases](https://github.com/tejasghutukade/agentshelf/releases) and run it. It installs for your user
   account only, so it needs no administrator rights.
2. The installer isn't code-signed yet, so your browser and Windows may warn you: follow
   [Opening AgentShelf the first time](#opening-agentshelf-the-first-time).

### Opening AgentShelf the first time

Apps that aren't signed with a paid Apple or Microsoft certificate get a warning the first time they open.
Signing and Apple notarization are planned; until then, these steps let you open the app. You only need to do
this once per install. Updates installed from **Settings → Updates** open without the warning.

#### macOS 15 (Sequoia) and later

1. Open **AgentShelf** from Applications. macOS says *"AgentShelf" Not Opened*. Click **Done**.
2. Open **System Settings → Privacy & Security** and scroll down to **Security**.
3. Next to *"AgentShelf" was blocked to protect your Mac*, click **Open Anyway**, and enter your password.
4. Click **Open Anyway** once more in the dialog that appears. AgentShelf opens, and from now on it opens
   normally.

On macOS 14 (Sonoma) and earlier, you can instead Control-click AgentShelf in Applications, choose **Open**,
then click **Open** in the dialog.

If macOS says the app *"is damaged and can't be opened"*, or **Open Anyway** doesn't appear, clear the
download flag in Terminal and open the app again:

```sh
xattr -dr com.apple.quarantine /Applications/AgentShelf.app
```

#### Windows

1. **When downloading:** Microsoft Edge may say the installer *isn't commonly downloaded*. Click **…** next to
   the download, choose **Keep**, then **Show more → Keep anyway**. Chrome may ask you to confirm with **Keep**.
2. **When running the installer:** SmartScreen says *"Windows protected your PC"*. Click **More info**, then
   **Run anyway**.

If **Smart App Control** is on (Windows 11), it blocks unsigned apps and offers no **Run anyway** button. The
installer can then only run with Smart App Control turned off in **Windows Security → App & browser control**.
Signed builds will remove the need for this.

### Help pay for signing

Signing costs about $220 a year: $99 for the Apple Developer Program (needed for notarization) and about $10 a
month for Windows code signing. AgentShelf is free, so these come out of pocket. If AgentShelf is useful to you,
a coffee goes straight to removing these warnings for everyone.

<a href="https://buymeacoffee.com/tejasghutukade"><img src="https://img.shields.io/badge/Buy%20me%20a%20coffee-support%20signing-FFDD00?logo=buymeacoffee&logoColor=black" alt="Buy me a coffee to help pay for code signing" height="28"></a>

Search by meaning uses your GPU through Vulkan when the graphics driver supports it, and the CPU otherwise.

The app includes everything it needs: PDFium for PDFs, the llama.cpp runtime for local models, and the
`agentshelf-mcp` server. Models download from Hugging Face the first time you turn a feature on.

**Updates:** AgentShelf checks for a new version when it starts, and **Settings → Updates** installs it. Each
update is signed, and the app checks the signature before installing.

## Connect an agent

Open **Connect** in the app for ready-to-copy setup for Claude Code, Claude Desktop, Cursor and Codex. With
Claude Code, for example:

```sh
claude mcp add agentshelf --scope user -- /Applications/AgentShelf.app/Contents/MacOS/agentshelf-mcp
```

On Windows, Connect shows the same commands with the installed path of `agentshelf-mcp.exe`.

The app also serves MCP over HTTP on `127.0.0.1`, with a token, for clients that prefer a URL.

![The Connect panel: copy-ready setup for Claude Code, Claude Desktop, Cursor and Codex, and the local HTTP endpoint](docs/screenshots/connect-an-agent.png)

## Models

All models run locally through llama.cpp:

| Use | Model | License |
|---|---|---|
| Search by meaning (Apple Silicon) | Qwen3-Embedding 0.6B | Apache-2.0 |
| Search by meaning (other Macs) | Granite Embedding 97M multilingual | Apache-2.0 |
| Reading scanned pages | Baidu Unlimited-OCR | MIT |
| Reranking (optional, off by default) | BGE Reranker v2 m3 | Apache-2.0 |

## Privacy

AgentShelf makes only three kinds of network request: model downloads from Hugging Face, update checks against
this repository's GitHub Releases, and MCP connections from agents on your own computer. It has no accounts,
analytics or telemetry.

## Build from source

Prerequisites: Rust (the toolchain is pinned in `rust-toolchain.toml`), Node 22, and the
[Tauri prerequisites](https://v2.tauri.app/start/prerequisites/).

```sh
scripts/fetch-pdfium.sh            # PDFium, pinned and checksum-verified, into vendor/
scripts/fetch-llama.sh             # llama.cpp runtime for local models
cargo test --workspace             # engine tests
cd apps/desktop && npm install && npm run tauri dev
```

The command-line tool (`cargo run -p agentshelf-cli -- <command>`) does everything the app does:

```sh
agentshelf add ~/Documents/manuals          # link a folder and index it
agentshelf search "cross-reference stream"  # ranked passages with shelf:// references
agentshelf grep -i "shall ignore" -C 1      # regex over the text, with page numbers
agentshelf read 'shelf://1/1/p21#58179-58269'
agentshelf embed                            # turn on search by meaning
```

Set `AGENTSHELF_HOME` to use a separate data folder, and `AGENTSHELF_LOG=debug` for logs.

| Path | What |
|---|---|
| `crates/agentshelf-core` | Engine: SQLite storage (FTS5 + sqlite-vec), parsing, chunking, search |
| `crates/agentshelf-infer` | Local models: registry, downloads, llama.cpp sidecars |
| `crates/agentshelf-mcp` | MCP server and the `agentshelf-mcp` stdio bridge |
| `crates/agentshelf-cli` | `agentshelf` command-line tool |
| `apps/desktop` | Desktop app (Tauri 2, React, TypeScript) |

## Releasing

Push a tag (`git tag v0.2.0 && git push origin v0.2.0`). The Release workflow builds both Macs and Windows, attaches the
DMGs and the Windows installer, and publishes the signed update packages and `latest.json` that installed apps update from. It needs the
`TAURI_SIGNING_PRIVATE_KEY` repository secret, and the version in `apps/desktop/src-tauri/tauri.conf.json`
must match the tag.

## Support

AgentShelf is free and open source. If it saves you time, you can
[buy me a coffee](https://buymeacoffee.com/tejasghutukade). The first goal is paying for Apple and Windows code
signing, so the app opens without warnings.

## Contributing

Issues and pull requests are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

[GNU Affero General Public License v3.0](LICENSE) (AGPL-3.0-only). Copyright © 2026 Tejas Ghutukade.
