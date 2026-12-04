# Changelog

Each app version needs a section in this file. The version is the one in
`package.json`, and the same version must be in `src-tauri/tauri.conf.json` and
`src-tauri/Cargo.toml`. CI rejects a bump that does not add the matching
section. The release draft uses that section as its body.

The entries say what changed and why it mattered, in the words of the person who
had to live with it.

## [0.3.2] - 2026-12-04

### Fixed

- The catalog update fills the request options of a model. The tool could only write `known` and `native`, so the effort levels a provider documents never reached the model form or the request dialog.
- The catalog update cannot lose its progress dialog. Closing it left a run nobody could watch, and the next attempt answered that one was already running.
- The tool log of the catalog update follows the output.
- A catalog run that is dropped no longer blocks every later run with "A catalog update is already running."
- An edit or a patch outside the workspace applies after the user accepts it. The approval was only probed, and the real edit always failed.
- Deleting an agent or a skill only removes a folder the app handed out. The command trusted the path the window sent.
- A rollback can only delete a file the checkpoint of that turn holds.
- The language server command of the window only sends the read-only methods, so it cannot ask a server to format a file or run a server command.
- The secret files are created private and written whole or not at all. A crash in the middle of a save used to leave a truncated key file.
- The Spanish plurals show the right form. "3 modelo" and "Se detectaron 1 modelos" are gone.
- The cancel button of a question says "Cancel". It said "Off".
- The context meter no longer rebuilds the system prompt and every tool schema ten times a second while a reply streams.
- A long file in the read dialog lays out once, not once per line.
- The workspace file search no longer walks the disk on the main thread.
- Saving the chats writes only the chats that changed, and a failed save makes the next one write everything. Every save used to rewrite every chat and read them all back.
- An MCP server starts once per server instead of once per tool call. A failed or timed out call restarts it.
- The session list only re-renders the row whose preview changed.
- Body text scales with the text size setting. It scaled with its square, so at 140% the chat text was half again as large as the rest.
- The Settings search filters the agents and skills tables, like the other panels.
- The Spanish strings carry their accents.

### Added

- The catalog update writes the whole request contract of a model: reasoning modes and effort levels, sampling, token field and service tiers. A partial contract keeps the fields it does not mention.
- The model form and the request dialog read that contract from the user catalog, so the effort levels of a model the app did not know show up.
- The Settings search highlights the matches in the agents and skills tables.
- The tab strips of the question dialog, the agents and the skills answer to the arrow keys.
- The dialog, the dropdown and the tables carry what a screen reader needs: the active option, the column of a cell and the panel of a tab.

### Changed

- The colors of the context categories and of the shell mode, and the 2px spacing, are tokens in `tokens.css`. The look is the same.
- The build drops the unused `esbuild` and `happy-dom` and the dead frontend code behind them. The install is smaller.
- `es.json` may use accented letters. The rule asks for ASCII punctuation.

## [0.3.1] - 2026-12-04

### Fixed

- A pasted image is named after its content. The same file pasted twice is one attachment, not two.
- The request options that could not be changed now can. The temperature and the thinking mode send the value you type, and the panel says that the provider documents a single value.
- The change bar counts the lines a file really changed. The diff runs in Rust with a real diff engine, so a big file no longer falls back to a guess.
- A language server no longer overlaps another one. A file name wins over an extension, so `docker-compose.yml` goes to the compose server and `playbook.yml` to the ansible one.
- The background tool row no longer repeats "Stops when this turn ends." Only the description of the command stays.
- The Terraform language server installs the current release.
- The dependency audit passes again. `dompurify` below 3.5.0 could put a template expression back together when the sanitized text was parsed again, and it reached the chat through the markdown sanitizer and through mermaid. `minimatch` below 11.0.8 could be drowned by a crafted pattern, and it reached the build through eslint.

### Added

- The catalog of a provider updates from the app. The button in the providers table reads the official docs of that provider and fills the real limits, prices and flags of its models. The result goes to the user catalog in the config dir, so it works from the installed app and the models use the new data right away. A model the provider added in the meantime shows up in the picker.
- Every agent prompt is XML for every model. The tags divide the prompt, the answer stays markdown.
- `fetch_url` shows the icon of the page on the right of the tool row. The model never sees it.
- The `sleep` tool waits up to 15 minutes and ends early when the turn is cancelled.
- `/help` sends the app reference to the chat, so the agent can answer questions about k-agent.
- The background tool asks for a log file, so there is something to read on a later turn.

## [0.3.0] - 2026-12-02

### Fixed

- A pasted image lands once. The composer handled the same paste twice, and the clipboard handed the same file over under two names.
- A pasted file keeps a name you can tell apart. Everything arrived as `image.png`.
- Choosing an option in a dropdown no longer closes the dialog. The menu sits outside the dialog surface, so the outside click read it as a click on the scrim.
- The dialog under the one in front comes back as soon as the front one starts to close, and it no longer takes the focus back.
- Escape inside a dropdown closes the dropdown first.
- `fetch_url` reads a text file, not only a page. A `.txt`, a `.json`, or a `.ts` comes back as its content.
- `fetch_url` has a token limit instead of a byte limit. It takes up to 200000 tokens, or what is left in the context of the agent that asked, and it says so when the page does not fit.
- An interrupt kills the command and everything it started. A bash call that outlived the timeout used to leave its children running.
- An interrupt ends the turn at once. A tool that never returned used to keep the chat busy.
- A page shot and an image from `read` fit the ratio a provider accepts. An extreme strip used to fail every later message in the chat.
- A queued message that cannot start stays in the queue. Retrying it in a loop used to freeze the window.
- The background log follows the output. It jumped back to the top on every refresh.
- The subagent window shows the model it runs on and the context it carries, and both update while it runs.
- Linux no longer forces the WebKit compositor. The setting that turns the window animations off stays as it is.
- A long chat keeps the space between the messages. The virtual window had no gap, so the bubbles sat against each other.
- The change bar counts the lines a file really changed. A missing revision was read as an empty file, so a file that was still on disk counted as fully deleted.
- The change bar lists every file a multi file patch touched, not only the first one.
- `fetch_url` counts in tokens. The byte cap let through much more text than the token limit allowed.
- The dependency audit passes again. `cross-spawn` and `ws` carried a command injection flaw and a memory exhaustion flaw, and both reached the build through the lint and test tooling.
- The conversation row of the context dialog is not a link any more. The transcript is long and it changes while the dialog is open.

### Added

- Panics and webview errors are kept in `crash.log` in the app data dir. The app leaves the terminal, so there was nowhere to look.
- The context breakdown opens. Every row of the context dialog shows what fills it: the system prompt, the tool definitions, the rules, the conversation.
- The notes say not to read the file to know what is in it, and to clear out the bullets that no longer apply.
- `fetch_url` caches the whole response for 6 hours. A response that does not fit stays in the cache, and the error names the `offset` and `limit` to read it in sections.
- The `background` tool takes a `description` like `bash` does. The tool row says what the command does instead of only that it stops with the turn.
- The window can run without the GPU. Appearance has a switch that turns off hardware acceleration, for a window that comes up blank or flickers.
- A machine with two graphics processors can pick one. Appearance lists the processors it found, and the choice lands on the next start.
- A graphics change says so and offers a restart. The renderer is picked when the app starts, so the panel warns that a restart is pending and has a button that restarts the app right there.
- The Providers panel updates the model catalog. A button per provider runs the catalog agent with the app generation model, so the snapshot no longer waits for the next release.
- A chat can allow every tool. The switch next to the model request options turns the prompts off for that chat, and the permission prompt offers the same choice.
- The permission prompt names the two grants. "Allow this tool" runs one tool for the chat, "Allow all tools for this chat" runs every tool for the chat.
- The catalog updater writes only the two files it owns. The `update_model_catalog` tool merges the entries of one provider into `models.json` and sets the snapshot date, and it refuses every other path.

## [0.2.9] - 2026-11-24

### Fixed

- A covered dialog stays under the one in front. Its scrim and outside click no longer jump to a dialog that is behind.

### Added

- Window animations can be turned off on their own. Dialogs, menus, and the composer mode switch stop moving, and the other motion stays.

## [0.2.8] - 2026-11-24

### Fixed

- A background process stays on the status bar only while it is still running, and it leaves when the turn ends.
- The dialog scrim blurs the page behind it a little harder, and only the top dialog paints that scrim.
- Linux starts WebKit with the classic compositor. WebKitGTK 2.54 flashes the last frame of a CSS transition, and holding the blur until the animation ends did not stop it.
- Web search alternates Bing and DuckDuckGo. The second engine runs only when the first page is unusable.
- An empty `fetch_url` page is not cached for an hour. `fetch_url` no longer takes a language. A thin script page is rendered once.
- The plan agent gets the tool instructions. Those lines used to appear only when `bash` was enabled.
- Tool instructions name the path argument each tool takes, and `grep` no longer reads as if `count` were an argument.
- Gemini 4 sends a thinking level instead of a bare thought flag. A thought flag on a model that has no thinking config made the request fail. A function call id from Gemini is sent back with the tool result.
- `fetch_url` no longer carries the unused private-address classifier. IP literals were already rejected before it ran.

## [0.2.7] - 2026-11-24

### Fixed

- Images from read and page shot fit the preview. A tall or wide shot stays inside the dialog, and the tool row shows a bounded thumb.
- Rewind, retry, and edit are visible on a user message again. Edit rewinds and puts the same text back in the composer.
- Enter on an empty composer focuses the composer. A focused button no longer opens.
- The dollar estimate keeps what compact removed. The ring still shows the context that remains.
- The change bar counts lines against the first version of each file in the session. A file created here stays additions until a line from that start is gone.
- Bash no longer writes, moves, or deletes files. Those commands name the tool that can rewind. A tool the agent does not have tells the user they may have switched agents.
- Dialog glass blurs only the top dialog, and only after the open animation. Linux no longer flickers a transforming blur, and stacked dialogs do not each pay for a blur.

### Added

- Action commands show that they are running. Compact, undo, and redo during a reply ask whether to interrupt or wait.
- A background process is listed while the turn runs and is stopped when the turn ends. Start it again on the next turn if it is still needed.
- A running bash call can be opened, and the output updates while the command is still running.
- Chats of 40 messages or more window the transcript so a long thread does not lay out every message.
- fetch_url renders a script shell in WebKit on Linux when the static extract is empty, so a client-rendered page can still yield text.
- The unmerged shell and Windows console work from pull request 71 is in this branch. A shell command no longer shows the thinking line, the bubble shows the command and its output together, and Windows release builds do not open a console for the app or its child processes.
- The model catalog adds Claude Fable 5.2, DeepSeek Flash, and Gemini 4 Carbon, Hydrogen, and Neon from the current official model pages.
- The Rust audit can pass again. `cookie` and `url` moved to the patched releases, and `zip` moved to 9 so the archive reader checks entry names.
- The CI runs when a commit lands on `dev` or `main`. A pull request no longer starts a second run.

## [0.2.6] - 2026-10-31

### Fixed

- Command lookup sees the user shell PATH again. The probe treated `/bin/sh` as the login shell, so it never read the zsh or bash profile and missed node and the other commands installed there.
- A markdown table stays inside the message. A wide table used to stretch the whole message sideways.

## [0.2.5] - 2026-10-29

### Fixed

- Edit matches the file text. A miss returns the exact lines, so the next try can copy them. The old error talked about indentation that was already right, and a guessed strip of read line numbers could rewrite the wrong span.
- Automatic compact now shrinks what the model sees. It used to keep the last two messages, so one huge turn never left the window. The chat on screen stays. Turns and tool results the model no longer sees are marked omitted. The message just sent stays even when it is large. Task and skill results stay verbatim on later compacts. A system prompt that is already over the limit still cuts older turns.
- A file mention whose path has a space is one reference again. It is written as `@"my file.ts"`, so the highlight and the replacement still see the whole path.
- A turn that ended with reasoning and no text no longer stops in silence. The model is asked once to continue, then the chat shows an empty-response error.
- The context ring uses the same 128k window as compact when the catalog omits a context size.

### Added

- `/compact` runs the same compact by hand.
- A task row shows the agent that was launched.
- Compact uses the app generation model. A transcript that does not fit that model is summarized in parts. Task and skill results stay in the summary.

### Changed

- The turn order tells the model to load a listed skill when it can help answer the question. The line that said to call only tools from the request list is gone, because that list is already the only tools the request has.

## [0.2.4] - 2026-10-28

This is everything since 0.2.1, the version on main. 0.2.2 and 0.2.3 never shipped.

### Fixed

- The release build stopped on a Tauri version check. The Rust crates had moved to a newer minor and the JavaScript packages had not. The packages now share the locked minor.
- A shell command queued in one chat was dropped while another chat was answering, and retry was blocked the same way. Each chat now starts its own command.
- The macOS build called a Linux-only process call, so that release could not compile. macOS now finds the app's children through its own process list and kills them on exit. Windows resumes a suspended child even when its thread shows up late, and a batch file whose path has spaces still starts.
- File writes that overlap no longer share one temporary name. A failed edit or patch rolls the file back the same way, whole or not at all.
- The edit tool says what the file really looks like when the text is not found, and it never leaves a half written file. The message names the line endings of the file and the line that starts the same, with the indentation it has and the one the oldString asks for. The text goes to a file of its own and the target is replaced with a rename, so a failure leaves the file as it was. The write tool and the patch tool write the same way.
- The chat no longer gets stuck when a tool answers with something the app cannot read. The answer was encoded with a panic and the app is built to abort on a panic, so the whole process died in the middle of the turn: the message of the user stayed there without an answer and the file of the session could end up half written. The answer is now encoded without a panic, the session file is written whole or not at all, and a turn that waits for the user cannot wait forever.
- The children of the app die with it. On Linux the signal was already there, but on Windows the processes were left running and kept the processor busy after the app closed, one set for each time the app was opened and closed.
- The screenshot refuses a capture of one pixel. It answered "ok" with a picture of a single pixel when the selector matched a tiny box, and the model took that picture for the page.
- A tool that fails is shown as failed. The errors of the MCP servers were rendered as a success, so a broken server looked like a tool that did nothing.
- The button that improves the prompt works while the chat answers, and it says why it is off. It turned itself off when a turn was running and the tooltip blamed the model, which was already chosen, so it looked broken.
- A chat that one window deletes is not deleted by another window. The backend only removes the chats that the window that saved named, and a chat of another window survives.
- The names of the commands that need a confirmation follow the host. The names of Windows are not commands of Linux, and a program of Linux keeps its extension.
- Two writes of the same chat no longer share the name of the temporary file. The file of the session is written whole, and the temporary name carries the process and a counter of its own.

### Added

- Each chat runs on its own. A chat that is answering keeps going when you open another one, and the new chat can send its message and be answered while the first one finishes. The composer, the escape key and the queue of a chat only look at the turn of that chat.
- Every tool has an icon. Seven of them had none and left an empty gap in the list of the tools.
- The undo says what it does not undo. Only the edits of the files are rolled back, and the changes made with commands are not, which the dialog now says before the user confirms.
- The row of a tool shows a short summary instead of the whole list of the parameters while the tool runs. The raw parameters were shown until the tool answered, and the row jumped when it did.
- The MCP servers table shows how many tools a server has, and the dialog lists each parameter with its type, whether it is required, and what it does. The cell used to dump every tool name on one line, so a server with many tools was unreadable.
- A tool call that comes from an MCP server shows the server and the tool. The row used to show the internal name the model calls.
- The changelog, the CI and the release work as one flow. Every version needs its section in `CHANGELOG.md`, the CI checks it, and the release takes that section as the body of the draft.

### Changed

- The CI runs when a pull request is opened and when the branch lands in `main`. The same commit was checked twice before, once for the push of the branch and once for the pull request.
- The dependencies of the build were updated and the lock file of the backend is kept now. The advisories of the frontend and of the backend are gone, the build of a release is the same everywhere, and the CI can watch for the new ones.
- The shell, the paths, the permissions of the secret files, the language servers, the MCP servers and the archives now take the algorithm that fits the host instead of assuming Linux. The Windows build gets the job object that kills the tree of processes, the access control list that only the owner can read, the resolution of the commands that live in a `.cmd` file, and the archives that no longer need `gzip`, `unzip` or `tar` in the system.
- The release reads the version and the notes in one step, so the draft uses the same version the CI just checked.

## [0.2.3] - 2026-10-27

### Fixed

- The release build stopped on a Tauri version check. The Rust crates had moved to a newer minor and the JavaScript packages had not. The packages now share the locked minor.
- A shell command queued in one chat was dropped while another chat was answering, and retry was blocked the same way. Each chat now starts its own command.
- The macOS build called a Linux-only process call, so that release could not compile. macOS now finds the app's children through its own process list and kills them on exit. Windows resumes a suspended child even when its thread shows up late, and a batch file whose path has spaces still starts.
- File writes that overlap no longer share one temporary name. A failed edit or patch rolls the file back the same way, whole or not at all.

## [0.2.2] - 2026-10-27

### Fixed

- The edit tool says what the file really looks like when the text is not found, and it never leaves a half written file. The message names the line endings of the file and the line that starts the same, with the indentation it has and the one the oldString asks for. The text goes to a file of its own and the target is replaced with a rename, so a failure leaves the file as it was. The write tool and the patch tool write the same way.
- The chat no longer gets stuck when a tool answers with something the app cannot read. The answer was encoded with a panic and the app is built to abort on a panic, so the whole process died in the middle of the turn: the message of the user stayed there without an answer and the file of the session could end up half written. The answer is now encoded without a panic, the session file is written whole or not at all, and a turn that waits for the user cannot wait forever.
- The children of the app die with it. On Linux the signal was already there, but on Windows the processes were left running and kept the processor busy after the app closed, one set for each time the app was opened and closed.
- The screenshot refuses a capture of one pixel. It answered "ok" with a picture of a single pixel when the selector matched a tiny box, and the model took that picture for the page.
- A tool that fails is shown as failed. The errors of the MCP servers were rendered as a success, so a broken server looked like a tool that did nothing.

- The button that improves the prompt works while the chat answers, and it says why it is off. It turned itself off when a turn was running and the tooltip blamed the model, which was already chosen, so it looked broken.
- A chat that one window deletes is not deleted by another window. The backend only removes the chats that the window that saved named, and a chat of another window survives.
- The names of the commands that need a confirmation follow the host. The names of Windows are not commands of Linux, and a program of Linux keeps its extension.
- Two writes of the same chat no longer share the name of the temporary file. The file of the session is written whole, and the temporary name carries the process and a counter of its own.

### Added

- Each chat runs on its own. A chat that is answering keeps going when you open another one, and the new chat can send its message and be answered while the first one finishes. The composer, the escape key and the queue of a chat only look at the turn of that chat.
- Every tool has an icon. Seven of them had none and left an empty gap in the list of the tools.
- The undo says what it does not undo. Only the edits of the files are rolled back, and the changes made with commands are not, which the dialog now says before the user confirms.
- The row of a tool shows a short summary instead of the whole list of the parameters while the tool runs. The raw parameters were shown until the tool answered, and the row jumped when it did.
- The changelog, the CI and the release work as one flow. Every version needs its section in `CHANGELOG.md`, the CI checks it and the checks of the app on every push and pull request, and the release takes the section of the version as the body of the draft.

### Changed

- The CI runs only when a pull request is opened and when the branch lands in `main`. The same commit was checked twice before, once for the push of the branch and once for the pull request.
- The dependencies of the build were updated and the lock file of the backend is kept now. The advisories of the frontend and of the backend are gone, the build of a release is the same everywhere, and the CI can watch for the new ones.

- The compatibility core. The shell, the paths, the permissions of the secret files, the language servers, the MCP servers and the archives now take the algorithm that fits the host instead of assuming Linux. The Windows build gets the job object that kills the tree of processes, the access control list that only the owner can read, the resolution of the commands that live in a `.cmd` file, and the archives that no longer need `gzip`, `unzip` or `tar` in the system.
