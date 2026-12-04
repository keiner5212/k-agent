# sleep

Wait without doing anything. The turn pauses until the wait is over.

## Does

- Wait for `seconds`, at most `900` seconds (15 minutes). A longer value is capped.
- End the wait early when the turn is cancelled. The tool returns a cancelled error.
- Return TOON with `status` and `waitedSeconds`.
- Show `Wait` as the tool title in the chat.
- Take an optional `reason` that says why the wait is needed.

## Does not

- Run anything. Use `bash` or `background` for that.
- Change the state of the workspace.
- Return the output of a process. Use `background` and read its log.
- Wait longer than 15 minutes in one call. Call it again if the work needs more.
- Keep the turn alive after the app is closed.

## Options

| Name      | Type   | Required | Default | Notes                                          |
| --------- | ------ | -------- | ------- | ---------------------------------------------- |
| `seconds` | number | yes      | -       | How long to wait. Greater than 0, at most 900. |
| `reason`  | string | no       | -       | Why the wait is needed.                        |

## Response

| Field           | Type   | Notes                              |
| --------------- | ------ | ---------------------------------- |
| `status`        | string | `ok` when the wait ran to the end. |
| `waitedSeconds` | int    | Seconds the tool actually waited.  |

See `response.toon` for the concrete wire shape the LLM sees.

## Errors

- `sleep must run on the async dispatch path.`: the tool ran on the sync path.
- `sleep needs `seconds` greater than 0.`: the argument is missing, zero, negative, or not a number.
- `The wait was cancelled.`: the turn was cancelled while the tool waited.

## Source

`src-tauri/src/tools/sleep.rs`, entry `SleepTool::execute()` and `execute_async()`.
