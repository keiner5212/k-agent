# update_model_catalog

Merge model facts into the bundled catalog of one provider. The model sends the entries it found in the official docs.

## Does

- Merge entries into `src-tauri/catalog/models.json` by `id`. An entry that exists is updated, an entry that does not exist is inserted in `id` sort order.
- Accept only ids that start with the provider prefix of the running catalog update, for example `anthropic/`.
- Update `contextWindow`, `maxOutputTokens`, `knowledge`, `input`, `output`, `reasoning`, `toolCall`, `structuredOutput`, `attachment`, `attachmentTypes`, `multimodal`, `effortLevels`, `cost`, `request`, `displayName`, and `family`.
- Keep the key order of every entry that the model did not touch, and the file format of the catalog.
- Add aliases to the existing aliases. An alias is never removed.
- Delete nothing. An id stays in the catalog even when the provider renamed the model.
- Require a `request` object with `known` and `native` for a new entry.
- Validate the merged file as a list of catalog entries before it is written.
- Write the file whole, with a temporary file and a rename.
- Set `Refreshed on YYYY-MM-DD` in `docs/model-catalog.md` to the day of the run.
- Run only inside a catalog update. The tool refuses to run without a registered provider scope.
- Return TOON with `status`, `provider`, `added`, `updated`, `refreshedOn`, `docsRefreshed`, and `note`.

## Does not

- Touch another provider. An id outside the provider scope returns an error.
- Delete or rename an entry. Use a new id with an alias instead.
- Take a path, a URL, or a provider name. The scope comes from the run.
- Read the official docs. Use `internet_search` and `fetch_url` for that.
- Change the bundled catalog of the running app. The app needs a rebuild to pick the file up.
- Refresh the limits from models.dev. That runs on its own when the app loads the catalog.

## Options

| Name               | Type   | Required | Default | Notes                                                                 |
| ------------------ | ------ | -------- | ------- | --------------------------------------------------------------------- |
| `models`           | array  | yes      | -       | Entries to add or to update. Max 200 items per call.                  |
| `models[].id`      | string | yes      | -       | Catalog id, `<provider>/<model>`. Must match the run prefix.          |
| `models[].cost`    | object | no       | -       | USD per million tokens: `input`, `output`, `cacheRead`, `cacheWrite`. |
| `models[].request` | object | no       | -       | Wire contract. `known` and `native` are required for a new entry.     |
| `models[].aliases` | array  | no       | -       | Extra ids that must keep matching the entry.                          |

## Response

| Field           | Type   | Notes                                                                |
| --------------- | ------ | -------------------------------------------------------------------- |
| `status`        | string | `ok` when the catalog was written.                                   |
| `provider`      | string | The provider the run was scoped to.                                  |
| `added`         | string | Comma separated ids that were inserted.                              |
| `updated`       | string | Comma separated ids that were merged.                                |
| `refreshedOn`   | string | The day written to `docs/model-catalog.md`.                          |
| `docsRefreshed` | string | `true` when the snapshot date was set.                               |
| `note`          | string | The running app still uses the bundled catalog. A rebuild is needed. |

See `response.toon` for the concrete wire shape the LLM sees.

## Errors

- `This tool only runs inside a model catalog update run.`: no provider scope was registered for the session.
- `update_model_catalog needs a models array.`: the `models` argument is missing or not an array.
- `update_model_catalog needs at least one model.`: the `models` array is empty.
- `update_model_catalog takes at most 200 models per call.`: the array is too long.
- `Every model needs an id.`: an entry has no `id`.
- `Every model must be an object.`: an entry is not a JSON object.
- `The source checkout is not a k-agent checkout.`: the root has no `src-tauri/Cargo.toml` with `name = "k-agent"`.
- `src-tauri/catalog/models.json has a broken entry: ...`: the catalog file does not parse.
- `src-tauri/catalog/models.json does not match the catalog format. Nothing was written.`: the file format is not the one the writer expects.
- `<path> is a symlink.`: a target file or folder is a symlink.
- `<path> is outside the source checkout.`: a target resolves outside the root.
- `A new model needs a request object with known and native.`: a new entry has no wire contract.
- `The new entry is not a valid catalog entry: ...`: an entry does not match the catalog schema.
- `The merged catalog is not valid: ...`: the merged file does not parse as a list of entries.

## Source

`src-tauri/src/tools/update_model_catalog.rs`, entry `UpdateModelCatalogTool::execute()`. The provider scope comes from `set_catalog_scope` in `src-tauri/src/tools/mod.rs`.
