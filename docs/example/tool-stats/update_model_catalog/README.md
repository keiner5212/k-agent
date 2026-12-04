# update_model_catalog

Merge model facts into the catalog of one provider. The model sends the entries it found in the official docs.

## Does

- Merge entries into the user catalog of the provider, `catalog.json` in the k-agent config dir, by `id`. An entry that exists is updated, an entry that does not exist is inserted.
- Accept only ids that are models of the provider the run was scoped to. The tool refuses any other id.
- Update `contextWindow`, `maxOutputTokens`, `knowledge`, `input`, `output`, `reasoning`, `toolCall`, `structuredOutput`, `attachment`, `attachmentTypes`, `multimodal`, `effortLevels`, `cost`, `request`, `displayName`, and `family`.
- Merge a patch onto the entry the catalog holds for the model, so a changed field keeps the fields the patch does not mention.
- Keep the id of the provider. A model that the catalog knows under another id keeps that id as an alias.
- Add aliases to the existing aliases. An alias is never removed.
- Delete nothing. An id stays in the catalog even when the provider renamed the model.
- Require a `request` object with `known` and `native` for a model that the catalog does not know yet.
- Write the file whole, with a temporary file and a rename.
- Run only inside a catalog update. The tool refuses to run without a registered provider scope.
- Return TOON with `status`, `provider`, `added`, `updated`, and `note`.

## Does not

- Touch another provider. An id that is not a model of the provider returns an error.
- Delete or rename an entry. Use a new id with an alias instead.
- Take a path, a URL, or a provider name. The scope comes from the run.
- Read the official docs. Use `internet_search` and `fetch_url` for that.
- Change the bundled catalog of the app. The user catalog is read on top of it.
- Refresh the limits from models.dev. That runs on its own when the app loads the catalog.

## Options

| Name               | Type   | Required | Default | Notes                                                                 |
| ------------------ | ------ | -------- | ------- | --------------------------------------------------------------------- |
| `models`           | array  | yes      | -       | Entries to add or to update. Max 200 items per call.                  |
| `models[].id`      | string | yes      | -       | Catalog id. It must be a model id of the provider.                    |
| `models[].cost`    | object | no       | -       | USD per million tokens: `input`, `output`, `cacheRead`, `cacheWrite`. |
| `models[].request` | object | no       | -       | Wire contract. `known` and `native` are required for a new model.     |
| `models[].aliases` | array  | no       | -       | Extra ids that must keep matching the entry.                          |

## Response

| Field      | Type   | Notes                                   |
| ---------- | ------ | --------------------------------------- |
| `status`   | string | `ok` when the catalog was written.      |
| `provider` | string | The provider the run was scoped to.     |
| `added`    | string | Comma separated ids that were inserted. |
| `updated`  | string | Comma separated ids that were merged.   |
| `note`     | string | The app reads the user catalog now.     |

See `response.toon` for the concrete wire shape the LLM sees.

## Errors

- `This tool only runs inside a model catalog update run.`: no provider scope was registered for the session.
- `update_model_catalog needs a models array.`: the `models` argument is missing or not an array.
- `update_model_catalog needs at least one model.`: the `models` array is empty.
- `update_model_catalog takes at most 200 models per call.`: the array is too long.
- `Every model needs an id.`: an entry has no `id`.
- `Every model must be an object.`: an entry is not a JSON object.
- `<id> is not a model of this provider.`: the id is outside the scope of the run.
- `Unable to read the user catalog: ...`: the catalog file does not parse.
- `A new model needs a request object with known and native.`: a new model has no wire contract.
- `The new entry is not a valid catalog entry: ...`: an entry does not match the catalog schema.

## Source

`src-tauri/src/tools/update_model_catalog.rs`, entry `UpdateModelCatalogTool::execute()`. The provider scope comes from `set_catalog_scope` in `src-tauri/src/tools/mod.rs`.
