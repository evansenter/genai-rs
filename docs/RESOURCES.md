# Resources

Every `/v1beta` resource is reached through a handle on `Client`, whose
methods are the resource's verbs:

| Accessor | Handle | Resource |
|----------|--------|----------|
| `client.agents()` | `Agents` | `/v1beta/agents` |
| `client.agents().templates()` | `AgentTemplates` | `/v1beta/agents/templates` |
| `client.interactions()` | `Interactions` | a stored interaction, by id |
| `client.webhooks()` | `Webhooks` | `/v1beta/webhooks` |
| `client.triggers()` | `Triggers` | `/v1beta/triggers` and their executions |
| `client.environments()` | `Environments` | `/v1beta/environments` |
| `client.environments().files()` | `EnvironmentFiles` | an environment's files |
| `client.credentials()` | `Credentials` | `/v1beta/credentials` |
| `client.voices()` | `Voices` | `/v1beta/voices` |
| `client.decisions()` | `Decisions` | `/v1beta/decisions` |
| `client.files()` | `Files` | `/v1beta/files` (the Files API) |
| `client.file_search_stores()` | `FileSearchStores` | `/v1beta/fileSearchStores` |
| `client.file_search_stores().documents()` | `FileSearchDocuments` | a store's documents |

A nested resource is a plain accessor that binds no ID:
`client.agents().templates()` takes a template's bare ID,
`client.environments().files()` takes the environment ID in each method, as
in Python, and `client.file_search_stores().documents()` takes the store
name to list and a document's full name otherwise. Lists return a builder
that ends in `.send()` (one page), `.pages()` or `.items()` (every page);
the two streams own a clone of the client, so they can be stored or
spawned. The conventions and the paging rules are in
[Resource handles and list builders](BUILDER_API.md#resource-handles-and-list-builders),
and the reasoning in D-016 (`DECISIONS.md`).

Creating an interaction is not a handle method: `client.interaction()` (the
builder), `client.execute(request)` and `client.execute_stream(request)`
stay on `Client`.

A client built with `with_api_version("v1")` reaches interactions, the
Files API and file search stores; agents, environments, webhooks,
credentials, voices, triggers and decisions answer 404 there
([Client configuration](CONFIGURATION.md#client-configuration)).

```rust,no_run
use futures_util::TryStreamExt;
use genai_rs::Agent;

# async fn run(client: genai_rs::Client) -> Result<(), genai_rs::GenaiError> {
let agent = client.agents().get("customer-sentinel").await?;
let all: Vec<Agent> = client.agents().list().items().try_collect().await?;
# let _ = (agent, all);
# Ok(())
# }
```

## Python to Rust

The handles follow the resource groups of the Python SDK (`google-genai`).
Required arguments are positional, as in Python; optional list arguments
become `with_*` setters.

| Python (`google-genai` 3.3.0) | genai-rs |
|------------------------------|----------|
| `client.agents.create(id=..., ...)` | `client.agents().create(&Agent::new(id, base_agent)...)` |
| `client.agents.create(..., agent_config={"type": "antigravity", "model": m, "max_total_tokens": n})` | `Agent::new(id, base_agent).with_agent_config(AntigravityConfig::new().with_model(m).with_max_total_tokens(n))` |
| `client.agents.get(id)` | `client.agents().get(id)` |
| `client.agents.list(page_size=, page_token=, parent=)` | `client.agents().list().with_page_size(n).with_page_token(t).send()` (no `parent`: see below) |
| (no equivalent) | `client.agents().list().pages()` / `.items()` |
| `client.agents.create(id=..., template="t@v1")` / `template="t"` | `client.agents().create(&Agent::from_template(id, AgentTemplateRef::pinned("t", 1)))` / `AgentTemplateRef::latest("t")` |
| `client.agents.create(..., environment=e)` | `Agent::new(id, base_agent).with_environment(e)` |
| `client.agents.list(template=t)` | `client.agents().list().with_template(t).send()` |
| `client.agents.update(id, update_mask=, description=, ...)` | `client.agents().update(id, &AgentUpdate::new().with_description(d).with_update_mask(m))` |
| `client.agents.delete(id)` | `client.agents().delete(id)` |
| `client.agents.templates.create(id=, base_agent=, ...)` | `client.agents().templates().create(&CreateAgentTemplateRequest::new(base_agent).with_id(id)...)` |
| `client.agents.templates.create(from_agent=a)` | `client.agents().templates().create(&CreateAgentTemplateRequest::from_agent(a))` |
| `client.agents.templates.get(id)` | `client.agents().templates().get(id)` |
| `client.agents.templates.get("t@v1")` | `client.agents().templates().get_version("t", 1)` |
| `client.agents.templates.list(page_size=, page_token=)` | `client.agents().templates().list().with_page_size(n).with_page_token(t).send()` |
| (no equivalent) | `client.agents().templates().list().pages()` / `.items()` |
| `client.agents.templates.update(id, update_mask=, ...)` | `client.agents().templates().update(id, &AgentTemplateUpdate::new().with_system_instruction(s).with_update_mask(m))` |
| `client.agents.templates.delete(id)` | `client.agents().templates().delete(id)` |
| `client.interactions.create(...)` | `client.interaction()...create()` (the builder) or `client.execute(request)`; unchanged, on `Client` |
| `client.interactions.create(..., stream=True)` | `client.interaction()...create_stream()` or `client.execute_stream(request)`; unchanged, on `Client` |
| `client.interactions.get(id)` | `client.interactions().get(id)` |
| `client.interactions.get(id, include_input=True)` | `client.interactions().get_with_input(id)` |
| `client.interactions.get(id, stream=True)` | `client.interactions().stream(id)` |
| `client.interactions.get(id, stream=True, last_event_id=e)` | `client.interactions().resume_stream(id, e)` |
| `client.interactions.cancel(id)` | `client.interactions().cancel(id)` |
| `client.interactions.delete(id)` | `client.interactions().delete(id)` |
| `client.webhooks.create(uri=, subscribed_events=, name=)` | `client.webhooks().create(&Webhook::new(uri, events).with_name(n))` |
| `client.webhooks.get(id)` | `client.webhooks().get(id)` |
| `client.webhooks.list(page_size=, page_token=)` | `client.webhooks().list().with_page_size(n).with_page_token(t).send()` |
| (no equivalent) | `client.webhooks().list().pages()` / `.items()` |
| `client.webhooks.update(id, update_mask=, name=, state=, ...)` | `client.webhooks().update(id, &WebhookUpdate::new().with_state(s).with_update_mask(m))` |
| `client.webhooks.delete(id)` | `client.webhooks().delete(id)` |
| `client.webhooks.ping(id)` | `client.webhooks().ping(id)` |
| `client.webhooks.rotate_signing_secret(id, revocation_behavior=)` | `client.webhooks().rotate_signing_secret(id, Some(behavior))` |
| `client.triggers.create(schedule=, time_zone=, interaction=, display_name=, ...)` | `client.triggers().create(&CreateTriggerRequest::new(schedule, time_zone, interaction).with_display_name(n))` |
| `client.triggers.get(id)` | `client.triggers().get(id)` |
| `client.triggers.list(page_size=, page_token=)` | `client.triggers().list().with_page_size(n).with_page_token(t).send()` |
| `client.triggers.list(filter_=)` | Not modeled: the API parses the filter, but every expression tried (`status = "ACTIVE"`, `status:ACTIVE`, `display_name = "x"`, `environment_id = "abc"`, ...) is a `400 Invalid filter expression`, and the syntax is not documented |
| (no equivalent) | `client.triggers().list().pages()` / `.items()` |
| `client.triggers.update(id, display_name=, status=)` | `client.triggers().update(id, &TriggerUpdate::new().with_status(s))` |
| `client.triggers.delete(id)` | `client.triggers().delete(id)` |
| `client.triggers.run(trigger_id)` | `client.triggers().run(trigger_id)` |
| `client.triggers.list_executions(trigger_id, page_size=, page_token=)` | `client.triggers().list_executions(trigger_id).with_page_size(n).with_page_token(t).send()` |
| (no equivalent) | `client.triggers().list_executions(trigger_id).pages()` / `.items()` |
| `client.environments.create(sources=, network=)` | `client.environments().create(&CreateEnvironmentRequest::new().add_source(s).with_network(n))` |
| `client.environments.create(from_environment=)` | `client.environments().create(&CreateEnvironmentRequest::from_environment(id))` |
| `client.environments.get(id)` | `client.environments().get(id)` |
| `client.environments.list(page_size=, page_token=)` | `client.environments().list().with_page_size(n).with_page_token(t).send()` |
| (no equivalent) | `client.environments().list().pages()` / `.items()` |
| `client.environments.delete(id)` | `client.environments().delete(id)` |
| `client.environments.files.list(environment, path, recursive=, page_size=, page_token=)` | `client.environments().files().list(environment_id, path).with_recursive(r).with_page_size(n).with_page_token(t).send()` |
| (no equivalent) | `client.environments().files().list(environment_id, path).pages()` / `.items()` |
| `client.environments.files.upload(path=, file=, environment_id=, mime_type=, overwrite=, extract=)` | `client.environments().files().upload(environment_id, path, EnvironmentFileUpload::new(data, mime_type).with_overwrite(o).with_extract(x))` |
| `client.environments.files.download(path=, environment_id=)` | `client.environments().files().download(environment_id, path)` (a directory comes back as a tar archive) |
| `client.credentials.create(id=, type_="bearer_token", token=, ...)` | `client.credentials().create(&CreateCredentialRequest::bearer_token(token).with_id(id))` |
| `client.credentials.create(type_=, ...)` (any type) | `client.credentials().create(&CreateCredentialRequest::new(CredentialConfig::...))` |
| `client.credentials.get(id)` | `client.credentials().get(id)` |
| `client.credentials.list(page_size=, page_token=)` | `client.credentials().list().with_page_size(n).with_page_token(t).send()` |
| (no equivalent) | `client.credentials().list().pages()` / `.items()` |
| `client.credentials.update(id, update_mask=, type_=, token=, ...)` | `client.credentials().update(id, &CredentialUpdate { token: Some(t), ..CredentialUpdate::new(type) }.with_update_mask(m))` |
| `client.credentials.delete(id)` | `client.credentials().delete(id)` |
| `client.voices.create(voice={"type": "prompted", ...}, store=True)` | `client.voices().create(&CreateVoiceRequest::prompted(prompt).with_display_name(n))` |
| `client.voices.create(voice={"type": "replicated", ...}, store=)` | `client.voices().create(&CreateVoiceRequest::replicated(source, consent).with_store(s))` |
| `client.voices.create(voice={..., "description": d, "language_code": l, "region_code": r, "accent": a, "persona": p, "context": c, "gender": g, "pitch": t})` | `CreateVoiceRequest::prompted(prompt).with_description(d).with_language_code(l).with_region_code(r).with_accent(a).with_persona(p).with_context(c).with_gender(g).with_pitch(t)` |
| `client.voices.create(voice={..., "sample_audio": ...})` | Not sent: output only, the API ignores it and generates the sample; read it on `Voice::sample_audio` |
| `client.voices.get(id)` | `client.voices().get(id)` |
| `client.voices.list(page_size=, page_token=, search=, type_=, gender=, language_code=, region_code=, accent=, persona=, contexts=, pitch=)` | `client.voices().list().with_page_size(n).with_page_token(t).with_search(q).with_voice_type(v).with_gender(g).with_language_code(l).with_region_code(r).with_accent(a).with_persona(p).with_context(c).with_pitch(p).send()` |
| (no equivalent) | `client.voices().list().pages()` / `.items()` |
| `client.voices.delete(id)` | `client.voices().delete(id)` |
| `client.decisions.create(model=, input=, questions={id: {"type": "noul", ...}, ...})` | `client.decisions().create(&CreateDecisionRequest::new(model, input).add_question(id, Question::noul(instructions)))`, with `model` `DEFAULT_DECISION_MODEL`, the one model the endpoint serves |
| `questions={id: {"type": "noul", "instructions": i, "criteria": {"true_description": t, "false_description": f}}}` | `Question::noul_with_criteria(i, NoulCriteria::new().with_true_description(t).with_false_description(f))` |
| `questions={id: {"type": "choice", "instructions": i, "criteria": {option: description, ...}}}` | `Question::choice(i, [(option, description), ...])` |
| `questions={id: {"type": "score", "instructions": i, "criteria": [level, ...]}}` | `Question::score(i, [level, ...])` |
| `input=` a string, one content block or a list (text, image, audio, document, video) | `CreateDecisionRequest::new(model, input)` with `input` a `&str`, a `Content` or a `Vec<Content>` (`DecisionInput`) |
| `instructions=` a text block or a list of them | Not modeled: `instructions` is sent as a string, which says the same as one text block |
| `client.files.upload(file=path, config={"mime_type": m, "display_name": n})` | `client.files().upload(FileUpload::from_path(path).with_mime_type(m).with_display_name(n))` |
| `client.files.upload(file=io_object, config={"mime_type": m})` | `client.files().upload(FileUpload::from_bytes(data, m))` |
| `client.files.upload(file=path, config={"name": n})` (a chosen `files/<id>`) | `client.files().upload_as(n, FileUpload::from_path(path))`, with `n` the full `files/<id>`: Python adds a missing `files/` prefix, and the crate rejects a bare ID. A second upload under a name in use is a `409 ALREADY_EXISTS`, so a retry cannot make a second file (D-039) |
| `client.files.get(name=)` | `client.files().get(name)` |
| `client.files.list(config={"page_size": n, "page_token": t})` (one page) | `client.files().list().with_page_size(n).with_page_token(t).send()` |
| iterating `client.files.list()` | `client.files().list().items()` (or `.pages()`) |
| `client.files.delete(name=)` | `client.files().delete(name)` |
| (no equivalent) | `client.files().wait_until_active(name, PollOptions::new())` |
| `client.files.download(file=)` | Not modeled: only a generated file can be downloaded (an uploaded one is a `400 Only GENERATED files can be downloaded`), and nothing the crate makes is one. A generated file's `FileMetadata::download_uri` says where to download it from |
| `client.files.register_files(uris=)` | Not modeled: the endpoint refuses API keys (`401 API keys are not supported by this API`) and wants OAuth, which the crate does not do |
| `client.file_search_stores.create(config={"display_name": n})` | `client.file_search_stores().create(&CreateFileSearchStoreRequest::new().with_display_name(n))` |
| `client.file_search_stores.create(config={"embedding_model": "models/<m>"})` | `client.file_search_stores().create(&CreateFileSearchStoreRequest::new().with_embedding_model("models/<m>"))` |
| `client.file_search_stores.get(name=)` | `client.file_search_stores().get(name)` |
| `client.file_search_stores.list(config={"page_size": n, "page_token": t})` (one page) | `client.file_search_stores().list().with_page_size(n).with_page_token(t).send()` |
| iterating `client.file_search_stores.list()` | `client.file_search_stores().list().items()` (or `.pages()`) |
| `client.file_search_stores.delete(name=)` | `client.file_search_stores().delete(name)` |
| `client.file_search_stores.delete(name=, config={"force": True})` | `client.file_search_stores().force_delete(name)` |
| `client.file_search_stores.upload_to_file_search_store(file_search_store_name=, file=path, config={"display_name": n, "mime_type": m})` | `client.file_search_stores().upload(store_name, FileUpload::from_path(path).with_display_name(n).with_mime_type(m))` |
| `client.file_search_stores.upload_to_file_search_store(file_search_store_name=, file=io_object, config={"mime_type": m})` | `client.file_search_stores().upload(store_name, FileUpload::from_bytes(data, m))` |
| `upload_to_file_search_store(config={"custom_metadata": [...], "chunking_config": {...}})` | `client.file_search_stores().upload(store_name, DocumentUpload::new(FileUpload::from_path(path)).add_custom_metadata(CustomMetadata::string(k, v)).with_chunking_config(ChunkingConfig::white_space(max_tokens, overlap)))` |
| `client.file_search_stores.import_file(file_search_store_name=, file_name=)` | `client.file_search_stores().import_file(store_name, file_name)` (or `&file`) |
| `client.file_search_stores.import_file(..., config={"custom_metadata": [...], "chunking_config": {...}})` | `client.file_search_stores().import_file(store_name, DocumentImport::new(file_name).add_custom_metadata(m).with_chunking_config(c))` |
| `client.file_search_stores.download_media(media_id=)` | Not modeled: it takes a `file_citation`'s `media_id`, which no live file search has served, and its endpoint is in neither the bindings dump nor the spec snapshot |
| `client.file_search_stores.documents.list(parent=, config={"page_size": n, "page_token": t})` (one page) | `client.file_search_stores().documents().list(store_name).with_page_size(n).with_page_token(t).send()` |
| iterating `client.file_search_stores.documents.list(parent=)` | `client.file_search_stores().documents().list(store_name).items()` (or `.pages()`) |
| `client.file_search_stores.documents.get(name=)` | `client.file_search_stores().documents().get(name)` |
| `client.file_search_stores.documents.delete(name=)` | `client.file_search_stores().documents().delete(name)` |
| `client.file_search_stores.documents.delete(name=, config={"force": True})` | `client.file_search_stores().documents().force_delete(name)` |
| (no equivalent) | `client.file_search_stores().documents().wait_until_active(name, PollOptions::new())` |

The "Not modeled" rows are dated under "Resource residue" in the
[gap tracker](INTERACTIONS_API_GAP.md#resource-residue-live-2026-11-05).

Python's `environments.files.upload` also takes a path or a file object as
`file` and guesses a missing `mime_type`; `EnvironmentFileUpload` takes the
bytes and an explicit MIME type.

Python's `files.upload` guesses a missing `mime_type` from a path, as
`FileUpload::from_path` does from the extension, and needs one for a file
object, as `FileUpload::from_bytes` does. A path upload's display name
defaults to the file name.

Python's `file_search_stores.upload_to_file_search_store` and
`import_file` return an operation; `upload` and `import_file` resolve it
(an import polls the operation until it is done, up to 60 s by default,
set with `DocumentImport::with_poll_options`) and return the new
`FileSearchDocument`. A document is named by its display name, else a path
upload's file name; an in-memory upload without one is unnamed. An imported
document is named after the file's ID, and is a copy: deleting the file
leaves it in place. Its document exists, pending, as soon as the import is
accepted, so an import that timed out is not retried: the error names the
operation and the document, and a second import makes a second document.

Python's `agents.list` takes `parent`, but the API ignores it: a listing
lists every agent whatever the value (see the
[gap tracker](INTERACTIONS_API_GAP.md#spec-only-query-parameters-live-2026-11-09)).
So `ListAgents` has no setter for it; drop the argument.

Python's `voices.list` takes a list of values for each filter, and the API
matches any of them. genai-rs sends one value per
filter, and a second `with_*` call replaces the first. To match any of
several values, list once per value (once per combination of values,
when two filters each take several) and merge the results: a filter
repeated with several values finds no voice the separate listings miss.
Setters that send several values could come as `add_*` methods without a
break (D-060).
Python's `contexts` argument is the `context` query parameter, set by
`with_context`.

## From the `Client` methods (0.10)

A `None` positional argument becomes an omitted setter.

| 0.10 | Now |
|------|-----|
| `client.create_agent(&agent)` | `client.agents().create(&agent)` |
| `client.get_agent(id)` | `client.agents().get(id)` |
| `client.list_agents(size, token, parent)` | `client.agents().list().with_page_size(size).with_page_token(token).send()` (`parent` was ignored, and is gone) |
| `client.delete_agent(id)` | `client.agents().delete(id)` |
| `client.get_interaction(id)` | `client.interactions().get(id)` |
| `client.get_interaction_with_input(id)` | `client.interactions().get_with_input(id)` |
| `client.get_interaction_stream(id, None)` | `client.interactions().stream(id)` |
| `client.get_interaction_stream(id, Some(last_event_id))` | `client.interactions().resume_stream(id, last_event_id)` |
| `client.cancel_interaction(id)` | `client.interactions().cancel(id)` |
| `client.delete_interaction(id)` | `client.interactions().delete(id)` |
| `client.create_webhook(&webhook)` | `client.webhooks().create(&webhook)` |
| `client.get_webhook(id)` | `client.webhooks().get(id)` |
| `client.list_webhooks(size, token)` | `client.webhooks().list().with_page_size(size).with_page_token(token).send()` |
| `client.update_webhook(id, &update, Some(mask))` | `client.webhooks().update(id, &update.with_update_mask(mask))` |
| `client.update_webhook(id, &update, None)` | `client.webhooks().update(id, &update)` |
| `client.delete_webhook(id)` | `client.webhooks().delete(id)` |
| `client.ping_webhook(id)` | `client.webhooks().ping(id)` |
| `client.rotate_webhook_signing_secret(id, behavior)` | `client.webhooks().rotate_signing_secret(id, behavior)` |
| `client.create_trigger(&params)` | `client.triggers().create(&params)` |
| `client.get_trigger(id)` | `client.triggers().get(id)` |
| `client.list_triggers(size, token)` | `client.triggers().list().with_page_size(size).with_page_token(token).send()` |
| `client.update_trigger(id, &update)` | `client.triggers().update(id, &update)` |
| `client.delete_trigger(id)` | `client.triggers().delete(id)` |
| `client.run_trigger(id)` | `client.triggers().run(id)` |
| `client.list_trigger_executions(id, size, token)` | `client.triggers().list_executions(id).with_page_size(size).with_page_token(token).send()` |
| `client.create_environment(&request)` | `client.environments().create(&request)` |
| `client.get_environment(id)` | `client.environments().get(id)` |
| `client.list_environments(size, token)` | `client.environments().list().with_page_size(size).with_page_token(token).send()` |
| `client.delete_environment(id)` | `client.environments().delete(id)` |
| `client.upload_file(path)` | `client.files().upload(FileUpload::from_path(path))` |
| `client.upload_file_with_mime(path, mime_type)` | `client.files().upload(FileUpload::from_path(path).with_mime_type(mime_type))` |
| `client.upload_file_chunked(path)` and its `_with_mime` / `_with_options` forms | `client.files().upload(FileUpload::from_path(path))`, which streams from disk; `.with_mime_type(mime_type)` for an explicit type |
| `client.upload_file_bytes(data, mime_type, Some(name))` | `client.files().upload(FileUpload::from_bytes(data, mime_type).with_display_name(name))` |
| `client.upload_file_bytes(data, mime_type, None)` | `client.files().upload(FileUpload::from_bytes(data, mime_type))` |
| `client.get_file(name)` | `client.files().get(name)` |
| `client.list_files(size, token)` | `client.files().list().with_page_size(size).with_page_token(token).send()` |
| `client.delete_file(name)` | `client.files().delete(name)` |
| `client.wait_for_file_ready(&file, poll_interval, timeout)` | `client.files().wait_until_active(&file.name, PollOptions::new().with_poll_interval(poll_interval).with_timeout(timeout))` |
