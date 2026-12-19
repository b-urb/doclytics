# Doclytics

![Doclytics Logo(created by Dall E)](doclytics-logo.webp)

![doclytics processing a test invoice: log output, then the custom fields it filled in Paperless](demo/demo.gif)

<sub>Recorded against a throwaway Paperless with a made-up invoice; to re-record see [demo/demo.tape](demo/demo.tape).</sub>

## Description

Doclytics is a straightforward Rust-based tool that integrates with the paperless-ngx API to fetch and update document metadata. It uses a language model, by default a local ollama and optionally any OpenAI-compatible provider such as OpenRouter, to extract and generate metadata for documents stored in a Paperless document library. The tool uses `reqwest` for making HTTP requests and `serde_json` for handling JSON data, ensuring seamless communication with the Paperless API and efficient data processing.

By interfacing directly with ollama, Doclytics automates the extraction of specified metadata from documents, utilizing the local LLM's capabilities to analyze document content and produce the required metadata in a JSON format. This metadata is then used to update the respective documents in the Paperless library, aiming to improve document organization and retrievability without overly complex processes or configurations.

## Prerequisites

Before setting up and running Doclytics, ensure you have the following prerequisites installed and configured:

1. **Rust Environment:** Doclyics is built with Rust, so you need to have Rust installed on your machine. If you haven't already installed Rust, follow the instructions on the [official Rust website](https://www.rust-lang.org/tools/install).

2. **Paperless-ngx Instance:** You should have a running instance of Paperless-ngx, as Doclytics interacts with its API. Ensure that your Paperless-ngx instance is accessible and that you have the necessary permissions to interact with it.
   1. Create a custom field called `tagged` of type `Boolean` in custom fields. Then create the fields you want filled, with the type you want, or let doclytics create its built-in ones, see [What doclytics fills in](#what-doclytics-fills-in).
   2. Get Your API-Token from clicking on "Your Username" -> My Profile -> API Auth Token

3. **Ollama Setup:**
   - **Ollama Installation:** Ensure that you have ollama installed and properly configured in your environment. Follow the installation instructions provided in the [ollama repository](https://github.com/ollama/ollama) to set up ollama on your system.
   - **Starting Ollama:** Once installed, you need to start the ollama service using the command `ollama serve`. This command initializes the ollama server, allowing Doclytics to communicate with it for processing documents.
   - **Model Selection:**
     - Pick a model that supports structured output and the language of your documents. `gemma4:12b-it-qat` (7 GB) fits a 10 GB GPU.

4. **Docker (Optional):** If you prefer to run Doclytics within a Docker container, ensure Docker is installed and running on your machine. This approach is beneficial for maintaining a consistent environment and simplifying deployment.

5. **Git:** To clone the Doclytics repository, you'll need Git installed on your machine. Git will allow you to obtain the latest version of the project and stay updated with any changes.

With these prerequisites met, you are now ready to proceed with the installation and configuration of Doclytics to enhance your document management workflow with advanced metadata extraction capabilities.
## Setup

1. **Install Rust:** Follow the installation guide on the [official Rust website](https://www.rust-lang.org/tools/install) to set up Rust on your system.

2. **Clone the Repository:** Use the command `git clone https://github.com/B-Urb/doclytics.git` to clone the project repository.

3. **Navigate to the Project Directory:** Change into the project's directory with `cd doclytics`.

4. **Build the Project:** Compile the project using `cargo build`.

5. **Run the Project:** Start the application with `cargo run`.

## Environment Variables

The application requires setting environment variables for its configuration. Below is a table describing each environment variable, indicating whether it is required or optional, its default value (if any), and a brief description:


| Environment Variable      | File key (`doclytics.toml`) | Required | Default Value                                | Description                                                                                                                                                                                                                                                                                                                                                                                           |
|---------------------------|---------|---------|----------------------------------------------|-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `PAPERLESS_TOKEN`         | `paperless_token` | Yes     | None                                         | The authentication token for accessing the Paperless API.                                                                                                                                                                                                                                                                                                                                             |
| `PAPERLESS_BASE_URL`      | `paperless_base_url` | Yes     | None                                         | The base URL for the Paperless API.                                                                                                                                                                                                                                                                                                                                                                   |
| `PAPERLESS_FILTER`        | `paperless_filter` | NO      | None: documents not tagged yet               | Paperless full-text query that narrows the documents to fetch, for example `tag:inbox`. Give it as plain text: doclytics URL-encodes it (before 2.7.5 it went into the URL as is). Documents already marked `tagged` are skipped either way.                                                                                                                                                                                                                                                                                                                                 |
| `LANGUAGE`                | `language` | No      | "EN"                                  | Language of the built-in prompt: EN or DE. Pick the one most of your documents are in. |
| `LLM_BASE_URL`            | `llm_base_url` | No      | `http(s)://OLLAMA_HOST:OLLAMA_PORT/v1`       | Base URL of any OpenAI-compatible chat-completions API (Ollama, OpenRouter, vLLM, LM Studio). Doclytics calls `LLM_BASE_URL/chat/completions`. |
| `LLM_API_KEY`             | `llm_api_key` | No      | None                                         | API key, sent as `Authorization: Bearer`. Needed for hosted providers such as OpenRouter; leave unset for a local Ollama. |
| `LLM_MODEL`               | `llm_model` | No      | `OLLAMA_MODEL`                               | Model name as the provider spells it, e.g. `openai/gpt-4o-mini` on OpenRouter or `llama3.1:8b` on Ollama. |
| `DOCLYTICS_ZDR`           | `doclytics_zdr` | No      | "false"                                      | `true`: only route to OpenRouter zero-data-retention endpoints. A model without one fails instead of falling back. See [LLM providers](#llm-providers). |
| `LLM_REASONING_EFFORT`    | `llm_reasoning_effort` | No | None | Sent as `reasoning_effort` with every request. `none` stops a thinking model (gemma4, qwen3.5, ...) from reasoning first: on Ollama's default 4096-token context it otherwise often runs out of tokens before it answers. Unset: the field is not sent. |
| `LLM_CONTEXT`             | `llm_context` | No | 4096 | Context size of the model in tokens. A document that does not fit is cut to its start and its end, and the log says so. Set it to what the server really offers: on Ollama that is `OLLAMA_CONTEXT_LENGTH`, which doclytics cannot set itself. |
| `LLM_TEMPERATURE`         | `llm_temperature` | No | 0 | 0 gives the same answer for the same document. `none`: not sent, for models that refuse the parameter. A fixed seed is always sent. |
| `OLLAMA_HOST`             | `ollama_host` | No      | "localhost"                                  | Hostname of the Ollama service. Only used when `LLM_BASE_URL` is unset. |
| `OLLAMA_PORT`             | `ollama_port` | No      | "11434"                                      | Port of the Ollama service. Only used when `LLM_BASE_URL` is unset. |
| `OLLAMA_SECURE_ENDPOINT`  | `ollama_secure_endpoint` | No      | "false"                                      | Whether to use HTTPS (`true`) or HTTP (`false`) for Ollama. Only used when `LLM_BASE_URL` is unset. |
| `OLLAMA_MODEL`            | `ollama_model` | No      | "llama2:13b"                                 | Model to use when `LLM_MODEL` is unset. |
| `BASE_PROMPT`             | `base_prompt` | No      | see [Example Prompt](example/example.prompt) | Rules for the model, sent as the start of the system message. Doclytics adds the fields, the allowed names and the answer format itself. |
| `LOG_LEVEL`               | `log_level` | No      | INFO                                         | Log level                                                                                                                                                                                                                                                                                                                                                                                             |
| `DOCLYTICS_EXTRACT_CUSTOM_FIELDS` | `custom_fields` in `[extract]` | No | "existing" | `off`, `existing` or `create`. See [What doclytics fills in](#what-doclytics-fills-in). |
| `DOCLYTICS_EXTRACT_FIELDS` | `fields` in `[extract]` | No | all | Comma-separated names of the custom fields to fill, for example `topic, sender`. |
| `DOCLYTICS_EXTRACT_TAGS` | `tags` in `[extract]` | No | "existing" | `off`, `existing` or `create`. See [What doclytics fills in](#what-doclytics-fills-in). |
| `DOCLYTICS_EXTRACT_DOCUMENT_TYPE` | `document_type` in `[extract]` | No | "existing" | `off`, `existing` or `create`. See [What doclytics fills in](#what-doclytics-fills-in). |
| `DOCLYTICS_EXTRACT_CORRESPONDENT` | `correspondent` in `[extract]` | No | "existing" | `off`, `existing` or `create`. See [What doclytics fills in](#what-doclytics-fills-in). |
| `DOCLYTICS_WEBHOOK_TOKEN` | `doclytics_webhook_token` | No      | None                                         | Shared secret for the webhook server. Set it to run doclytics as a server, see [Webhook mode](#webhook-mode). Unset: doclytics processes pending documents once and exits. |
| `DOCLYTICS_PORT`          | `doclytics_port` | No      | 3000                                         | Port of the webhook server.                                                                                                                                                                                                                                                                                                                                                                           |
| `DOCLYTICS_UI_AUTH`       | `doclytics_ui_auth` | No   | "basic"                                      | How the [web UI](#web-ui) is protected: `basic` (password = `DOCLYTICS_WEBHOOK_TOKEN`), `forward` (an `X-authentik-username` header from forward auth) or `none`. |
| `DOCLYTICS_REMOVE_BLANK_PAGES` | `doclytics_remove_blank_pages` | No | "false" | `true`: delete blank pages from each processed document. `dry-run`: only log which pages would go. See [Blank page removal](#blank-page-removal). |
| `DOCLYTICS_BLANK_PAGE_THRESHOLD` | `doclytics_blank_page_threshold` | No | 10 | A page with fewer non-whitespace characters than this counts as blank. |
| `DOCLYTICS_SPLIT_DOCUMENTS` | `doclytics_split_documents` | No | "false" | `true`: let the LLM find separate documents in one scan and split it. `dry-run`: only log the split. See [Splitting multi-document scans](#splitting-multi-document-scans). |
| `DOCLYTICS_SPLIT_DELETE_ORIGINAL` | `doclytics_split_delete_original` | No | "false" | `true`: paperless deletes the original after the split documents are consumed. `false`: the original is kept. |
| `DOCLYTICS_CONFIG`        | —       | No      | `./doclytics.toml` if present                | Path of the optional [config file](#config-file). Set but unreadable: doclytics exits with code 1. Empty counts as unset. |



Make sure to set the required environment variables (`PAPERLESS_TOKEN` and `PAPERLESS_BASE_URL`) before running the application. Optional variables have default values and will use those defaults if not explicitly set.
For Development these should be defined in a `.env` file located at the root of your project directory.

### Config file

Every variable can also be set in an optional TOML file, under its name in lower case (the "File key" column), as a
list of keys, with the `DOCLYTICS_EXTRACT_*` ones in a table `[extract]`: see [example/doclytics.toml](example/doclytics.toml).

* Doclytics reads the file named by `DOCLYTICS_CONFIG`, else `./doclytics.toml` in the working directory if it exists
  (`/usr/doclytics/doclytics.toml` in the Docker image). No file: environment variables only, as before.
* An environment variable that is set (even to an empty value) overrides the file's key.
* What to fill sits in one table, `[extract]`; every other key is at the top level.
* An unknown key or table, a setting removed in version 3, or a `DOCLYTICS_CONFIG` file that cannot be read stops doclytics at startup with exit code 1.
* Keys must be lower case. Values may be strings, numbers or booleans (`ollama_port = 11434`, `doclytics_zdr = true`).
* The file can hold `paperless_token` and `llm_api_key`: keep it out of git and readable only by doclytics.
* The [web UI](#web-ui) can edit some keys; mount the file writable (no `:ro`) if you use it.

```yaml
services:
  doclytics:
    image: bjoern5urban/doclytics:latest
    environment:
      DOCLYTICS_CONFIG: /config/doclytics.toml
    volumes:
      - ./doclytics.toml:/config/doclytics.toml:ro
```

## What doclytics fills in

One LLM call per document returns its title, custom fields, tags, document type and correspondent together. Each kind has one setting:

| Value | Meaning |
|---|---|
| `off` | Not asked and not changed. |
| `existing` (default) | Only what paperless already has: the model picks from the existing names, anything else is dropped. |
| `create` | Existing names come first; what is missing is created in paperless. |

```toml
[extract]
custom_fields = "create"
tags = "existing"
document_type = "existing"
correspondent = "create"
```

* **Title:** always set.
* **Custom fields:** `existing` fills every custom field in paperless, or only those named in `fields`, by its type: text, URL, date, number, amount (`EUR12.50`), yes/no or select. Document links are left out. `create` first adds the built-in fields that are missing: `topic`, `sender`, `recipient`, `category` (text), `date_received` (date) and `urgency` (select: low, medium, high). For any other field, create it in paperless with the type you want.
* **Tags** are added to the document's own tags, at most five. Inbox tags are never offered or set.
* A value the document does not give is left as it is in paperless. A value that does not fit the field's type is skipped and logged. A value the model finds replaces the one on the document, so name your `fields` if you keep others by hand.
* The names are part of the prompt: with several hundred of them raise `LLM_CONTEXT`, or doclytics logs that they do not fit and skips the document.
* A document without text is marked as processed and otherwise left alone.
* Doclytics asks for structured output (`response_format: json_schema`), which Ollama, vLLM, LM Studio and most OpenRouter models support. If the backend refuses that, doclytics asks again without it. It checks every answer itself too, so a model that ignores the schema cannot write a wrong name or type.

The optional [split check](#splitting-multi-document-scans) is a separate call before this one, since the parts get their own metadata later.

### Upgrading from version 2

`MODE`, `DOCLYTICS_TAGS`, `DOCLYTICS_DOCTYPE` and `DOCLYTICS_CORRESPONDENT` are gone. Doclytics stops at startup while one is still set and names its successor.

| Version 2 | Version 3 |
|---|---|
| `MODE` | `DOCLYTICS_EXTRACT_CUSTOM_FIELDS`, or `custom_fields` under `[extract]` |
| `DOCLYTICS_TAGS` | `DOCLYTICS_EXTRACT_TAGS`, or `tags` |
| `DOCLYTICS_DOCTYPE` | `DOCLYTICS_EXTRACT_DOCUMENT_TYPE`, or `document_type` |
| `DOCLYTICS_CORRESPONDENT` | `DOCLYTICS_EXTRACT_CORRESPONDENT`, or `correspondent` |
| `0` / `1` / `2` | `off` / `existing` / `create` |

* `MODE=0`, the old default, still filled existing custom fields. That is `existing` now; `off` really leaves them alone.
* Version 2 filled the fields your prompt named. Version 3 fills every custom field paperless has: limit it with `fields`.
* `BASE_PROMPT` no longer needs the list of fields or the JSON instructions. An old prompt still works, but remove those parts. A field only your prompt named is no longer created: create it in paperless.
* Fields version 2 created are text fields and stay so. To get a real date or select field, delete or rename the old `date_received` or `urgency` in paperless and use `create`.
* Documents longer than `LLM_CONTEXT` are cut. Set it if your model has more than 4096 tokens.

### Checking the quality

`doclytics eval` runs the extraction with your settings several times per document and changes nothing in paperless:

```bash
doclytics eval --runs 3 --limit 10 --out report.json
```

It prints, per field, how often the runs agree and how often there was an answer. `--query` takes a paperless full-text query; without it the documents are spread over the whole library. The report holds the text and the answers of each document, so that a person or a strong model can judge them against the text: keep it private. Names that `create` would add are not added during an eval, so each document is judged against the library as it is.

## Blank page removal

Off by default. With `DOCLYTICS_REMOVE_BLANK_PAGES=true`, doclytics checks every document it processes, after writing its metadata:

1. It downloads the archived (OCR) PDF (`/api/documents/{id}/download/`) and reads the text of each page.
2. A page with fewer non-whitespace characters than `DOCLYTICS_BLANK_PAGE_THRESHOLD` (default 10) counts as blank.
3. It deletes the blank pages with paperless's `bulk_edit` method `delete_pages`. Paperless then rewrites the original file and runs OCR again.

Safeguards:

* Start with `DOCLYTICS_REMOVE_BLANK_PAGES=dry-run`: the log lists `Document <id>: would remove blank pages [..] of <n> (dry run)` and nothing changes.
* A single-page document is never changed. If every page of a longer document looks blank, doclytics removes nothing and logs a warning, since that usually means OCR found no text rather than that the document is empty.
* Only documents whose original is a PDF and that have an archived version are checked. Images, office files and documents without an archive are skipped.
* If the archived PDF's page count differs from paperless's `page_count` (paperless is still reprocessing an earlier deletion), the document is skipped.
* If the text read from the archived PDF has less than 90% of the characters of paperless's own `content`, the PDF text could not be read reliably (unusual fonts) and the document is skipped.
* Errors are logged and the document is left as it is.

Limits: deletion changes the original file and cannot be undone in paperless. A page with only a photo, drawing or signature and no recognised text counts as blank: run dry-run first, and leave the flag off if your library has such pages. The paperless token needs change permission on the document. Tested with paperless-ngx 2.20; it needs a version with the `delete_pages` bulk edit method and the `page_count` field.

## Splitting multi-document scans

Off by default. With `DOCLYTICS_SPLIT_DOCUMENTS=true`, doclytics checks every document with at least two pages before it extracts metadata:

1. It reads the text of each page from the archived (OCR) PDF, with the same checks as [blank page removal](#blank-page-removal).
2. It sends the first 1500 characters of each page to the LLM, which answers with page groups as JSON, for example `[[1,2],[3]]`.
3. The answer must name every page exactly once, in order, with each group a run of consecutive pages. Anything else is logged as an invalid answer and the document is left unchanged.
4. A single group leaves the document untouched and processed as usual. Two or more groups are split with paperless's `bulk_edit` method `split`.

When paperless accepts the split, doclytics leaves a note on the original: `doclytics: split into pages 1,2,3-5 (task <id>)`. The parts do not inherit notes, so the note marks the original only. A later run that meets the original again checks that task: while it still runs the original is skipped, after it succeeded the original is processed as usual without a split check (say after its `tagged` field was set to false), and after it failed the split check runs again.

doclytics waits up to two minutes for paperless's split task (paperless 3 queues it), then marks the original as `tagged` and does nothing else with it. It waits because the parts copy the original's custom fields when the task runs. If it does not see the task finish, the original stays untagged until a later run. In webhook mode that is the next start of doclytics; the parts arrive through the webhook as usual. Paperless consumes the split documents as new documents named `<title> (split n)`, with files named `<id>_<first>-<last>.pdf`. They carry the original's tags and custom fields from before the split, so doclytics processes them like any new document: through the webhook, or on the next run. Their pages were grouped once, so the split check skips them, also when you split a document by hand in paperless.

Safeguards:

* Start with `DOCLYTICS_SPLIT_DOCUMENTS=dry-run`: the log lists `Document <id>: would split into pages 1-2,3 (dry run)` and nothing changes.
* Documents with more than 30 pages are skipped. That caps the prompt at about 45,000 characters (about 12,000 tokens), which is still more than a model with a 4k context (such as the default `llama2:13b`) can read. Give it a model with a larger context, or raise Ollama's `num_ctx`, before turning this on for long scans.
* The original is kept unless `DOCLYTICS_SPLIT_DELETE_ORIGINAL=true`. Paperless then deletes it once the split documents are consumed.
* Errors are logged and the document is left as it is. A split task that fails in paperless is logged when doclytics sees it, then the original is processed as one document.

Limits: the split is only as good as the LLM's reading of the page text. The prompt keeps a cover letter with the pages it encloses, but the LLM may still separate them. Run dry-run on a batch before turning it on. The paperless token needs the add-document permission, may add notes and must be able to read the tasks it starts, and with `DOCLYTICS_SPLIT_DELETE_ORIGINAL=true` it also needs delete permission and must own the document. Written against the paperless-ngx 2.20 API and tested live on 3.6.

## LLM providers

Doclytics talks to one OpenAI-compatible chat-completions endpoint. Ollama, OpenRouter, vLLM and LM Studio all serve one.

* **Local Ollama (default):** set nothing, or the `OLLAMA_*` variables as before. Doclytics uses Ollama's OpenAI-compatible `/v1` endpoint (Ollama 0.1.24 or newer; the model needs a chat template, which every library model has).
* **OpenRouter:**
  ```bash
  LLM_BASE_URL=https://openrouter.ai/api/v1
  LLM_API_KEY=sk-or-...
  LLM_MODEL=openai/gpt-4o-mini
  DOCLYTICS_ZDR=true
  ```
* **vLLM / LM Studio / others:** point `LLM_BASE_URL` at the server's `/v1` and set `LLM_MODEL`.

**Startup check:** before touching any document, doclytics calls `LLM_BASE_URL/models`. If the backend is unreachable or answers with an error, it exits with code 1 and names the URL it tried. If the configured model is not in the list (on Ollama: not pulled; `llama3.1` and `llama3.1:latest` match each other), it exits with code 1 and lists the models the backend has. Fix the URL or run `ollama pull <model>`, then restart. If doclytics may start before the LLM backend is up, give the container a restart policy (`restart: unless-stopped`) so it retries.

**Key handling:** pass `LLM_API_KEY` through the environment from a secret store (Docker/Kubernetes secret, `.env` that is not committed). Doclytics sends it only to `LLM_BASE_URL` and never logs it. The paperless token is never sent to the LLM provider.

**Zero data retention:** a hosted provider receives the full text of every document. `DOCLYTICS_ZDR=true` adds `"provider": {"zdr": true, "data_collection": "deny"}` to every request, so OpenRouter only routes to endpoints that retain no data ([list](https://openrouter.ai/api/v1/endpoints/zdr)). If the model has no such endpoint, OpenRouter answers 404, doclytics logs the error and leaves the document untagged; it never falls back to a retaining endpoint. The flag is OpenRouter-specific: other servers ignore the field (strict gateways may reject it with 400), so it gives no guarantee there and doclytics warns at startup. Accepted values: `true`/`false`, `1`/`0`, `yes`/`no`; anything else stops doclytics at startup.

## Docker Integration

To facilitate easier deployment and environment management, Doclytics provides a Docker container setup.

### Docker Image

The Docker image for Doclytics can be found on Docker Hub: `bjoern5urban/doclytics:latest`.

### Docker Compose

Here's an example `docker-compose.yml` snippet for setting up Doclytics:

```yaml
version: '3'
services:
  doclytics:
    image: bjoern5urban/doclytics:v1.0.0
    environment:
      PAPERLESS_BASE_URL: http://your-paperless-instance
      PAPERLESS_TOKEN: yourapitoken
    volumes:
      - ./data:/app/data
```

This configuration mounts a local directory (`./data`) to the `/app/data` directory inside the container, allowing persistent data storage.

### Docker Run

Alternatively, you can use `docker run` to start the container:

```bash
docker run --network="host" -e PAPERLESS_BASE_URL=http://your-paperless-instance -e PAPERLESS_TOKEN=yourapitoken bjoern5urban/doclytics:v1.0.0
```
Ensure to replace `http://your-paperless-instance` and `yourapitoken` with your actual Paperless instance URL and API token.
> [!IMPORTANT]
> When using `ollama serve` on the host system, please ensure you set the `OLLAMA_HOST` environment variable to `host.docker.internal`. This setting is crucial for proper communication between your containerized application and the Ollama service running on the host.


## Usage

Doclytics uses the custom field `tagged` to query documents not yet analyzed from your paperless instance. 
You can replace the rules the model gets with your own, see the [Example Prompt](example/example.prompt); the fields, the allowed
names and the answer format are added by doclytics.

If you want to explicitly reanalyze a specific document, the easiest way would be to set the `tagged` custom field to 
false in the UI.


### Webhook mode

By default doclytics processes every document matching `PAPERLESS_FILTER` once and exits (run it on a schedule). If the document list cannot be read in full after three attempts, it processes nothing and exits with an error, as it does when paperless fails three documents in a row, so a scheduled job shows the run as failed.
With `DOCLYTICS_WEBHOOK_TOKEN` set it instead stays running: it processes pending documents once at startup, then
listens on `DOCLYTICS_PORT` for paperless to report new documents and processes each one right away, one at a time.

`POST /webhook/document` with the JSON body `{"document_id": <id>}` (number or numeric string) and the header
`Authorization: Bearer <DOCLYTICS_WEBHOOK_TOKEN>` answers `202 Accepted` and queues the document. A missing or wrong
token gets `401`, a body without a valid id `400`. Documents whose `tagged` field is already `true` are skipped.

Set it up in paperless-ngx under Workflows:

1. Trigger: **Document Added**.
2. Action: **Webhook**
   - URL: `http://<doclytics-host>:3000/webhook/document`
   - Use parameters for webhook body: on, send webhook payload as JSON: on
   - Webhook params: `document_id` = `{{doc_id}}`
   - Webhook headers: `Authorization` = `Bearer <your token>`

If doclytics runs on the paperless host or in its internal network, keep paperless's
`PAPERLESS_WEBHOOKS_ALLOW_INTERNAL_REQUESTS` at its default `true`, and include the port in
`PAPERLESS_WEBHOOKS_ALLOWED_PORTS` if you restricted it.

### Web UI

In webhook mode the same port serves a small web UI. `/` shows the last run, how many documents were processed and
failed, and the 20 most recent errors. A document counts as failed when an error was logged while it was processed.
The counts live in memory and reset on restart.

`/config` edits the model (`llm_model`), the prompt (`base_prompt`) and what to fill (`custom_fields`,
`tags`, `document_type`, `correspondent` under `[extract]`) in the [config file](#config-file):

* Saving checks the values and that the provider lists the model, then rewrites only those keys in the
  file. Other keys and comments stay. A value left empty removes the key, so its default applies.
* No restart needed: the model and the prompt apply from the next document, what to fill from the next webhook (or after the startup run).
* A key set by an environment variable is shown read-only, since the variable overrides the file.
* The file must be writable by doclytics: mount it without `:ro`. Without `DOCLYTICS_CONFIG` the UI writes
  `./doclytics.toml`.

`DOCLYTICS_UI_AUTH` decides who may open it:

* `basic` (default): the browser asks for a login. Any user name, the password is `DOCLYTICS_WEBHOOK_TOKEN`.
* `forward`: for a reverse proxy with forward auth (Authentik). Requests need the `X-authentik-username` header the
  proxy sets after login, so nobody logs in twice. Only expose doclytics through that proxy: anyone who can reach the
  port directly can send the header.
* `none`: no check. Only behind a proxy that authenticates, or on a trusted network.

The webhook endpoint always needs its Bearer token, whatever this setting. Saving the config refuses requests from
other sites (`Sec-Fetch-Site`/`Origin` check).

## Contributing

Contributions are encouraged! If you're interested in enhancing Doclytics, please fork the repository, create a feature branch, and submit a pull request. For substantial changes or enhancements, opening an issue for discussion is recommended.

## License

Doclytics is released under the [MIT License](https://choosealicense.com/licenses/mit/).