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
   1. Create a custom field called `tagged` of type `Boolean` in custom fields. Furthermore, create an arbitrary number of fields, you want Doclytics to extract metadata for.
   2. Get Your API-Token from clicking on "Your Username" -> My Profile -> API Auth Token

3. **Ollama Setup:**
   - **Ollama Installation:** Ensure that you have ollama installed and properly configured in your environment. Follow the installation instructions provided in the [ollama repository](https://github.com/ollama/ollama) to set up ollama on your system.
   - **Starting Ollama:** Once installed, you need to start the ollama service using the command `ollama serve`. This command initializes the ollama server, allowing Doclytics to communicate with it for processing documents.
   - **Model Selection:**
     - For processing documents with ollama, the `llama2-7b` model can be used, but it may have difficulties returning outputs as plain JSON. 
     - Alternatively, the `llama2-13b` parameter model is known to work reasonably well with Doclytics, offering a good balance between performance and output quality. It's essential to choose a model that aligns with your requirements for metadata extraction accuracy and format.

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
| `LANGUAGE`                | `language` | No      | "EN"                                  | Allow to use translated base prompts (Support: EN, DE)                                                                                                                                                                                                                                                                                                                                                |
| `LLM_BASE_URL`            | `llm_base_url` | No      | `http(s)://OLLAMA_HOST:OLLAMA_PORT/v1`       | Base URL of any OpenAI-compatible chat-completions API (Ollama, OpenRouter, vLLM, LM Studio). Doclytics calls `LLM_BASE_URL/chat/completions`. |
| `LLM_API_KEY`             | `llm_api_key` | No      | None                                         | API key, sent as `Authorization: Bearer`. Needed for hosted providers such as OpenRouter; leave unset for a local Ollama. |
| `LLM_MODEL`               | `llm_model` | No      | `OLLAMA_MODEL`                               | Model name as the provider spells it, e.g. `openai/gpt-4o-mini` on OpenRouter or `llama3.1:8b` on Ollama. |
| `DOCLYTICS_ZDR`           | `doclytics_zdr` | No      | "false"                                      | `true`: only route to OpenRouter zero-data-retention endpoints. A model without one fails instead of falling back. See [LLM providers](#llm-providers). |
| `LLM_REASONING_EFFORT`    | `llm_reasoning_effort` | No | None | Sent as `reasoning_effort` with every request. `none` stops a thinking model (gemma4, qwen3.5, ...) from reasoning first: on a 4096-token context it otherwise often runs out of tokens before it answers. Unset: the field is not sent. |
| `LLM_CONTEXT_TOKENS`      | `llm_context_tokens` | No | Ollama: the context it runs the model with; other backends: no limit | Context of the model in tokens. Longer documents are cut to fit, see [Long documents](#long-documents). Set it for vLLM, LM Studio and hosted providers. |
| `OLLAMA_HOST`             | `ollama_host` | No      | "localhost"                                  | Hostname of the Ollama service. Only used when `LLM_BASE_URL` is unset. |
| `OLLAMA_PORT`             | `ollama_port` | No      | "11434"                                      | Port of the Ollama service. Only used when `LLM_BASE_URL` is unset. |
| `OLLAMA_SECURE_ENDPOINT`  | `ollama_secure_endpoint` | No      | "false"                                      | Whether to use HTTPS (`true`) or HTTP (`false`) for Ollama. Only used when `LLM_BASE_URL` is unset. |
| `OLLAMA_MODEL`            | `ollama_model` | No      | "llama2:13b"                                 | Model to use when `LLM_MODEL` is unset. |
| `BASE_PROMPT`             | `base_prompt` | No      | see [Example Prompt](example/example.prompt) | Prompt given to the model, for requesting metadata.<br/> Should contain the custom fields in paperless that you want doclytics.                                                                                                                                                                                                                                                                       |
| `LOG_LEVEL`               | `log_level` | No      | INFO                                         | Log level. `debug` writes document data (senders, subjects, LLM answers) to the log. |
| `MODE`                    | `mode` | No      | 0                                            | :warning: **Experimental**: Mode of operation. <br/>  0 = NoAnalyze(Doclytics does nothing for this field type), 1 = NoCreate (Doclytics does not create custom fields automatically in Paperless), 2 = Create (Doclytics automatically creates custom fields that do not exist in Paperless). All fields will be created as type "Text" at the moment. In stable support, the type will be inferred. |
| `DOCLYTICS_TAGS`          | `doclytics_tags` | No      | 1                                            | :warning: **Experimental**: Mode of operation. <br/> 0 = NoAnalyze(Doclytics does nothing for this field type), 1 = NoCreate (Doclytics does not create custom fields automatically in Paperless), 2 = Create (Doclytics automatically creates custom fields that do not exist in Paperless). All fields will be created as type "Text" at the moment. In stable support, the type will be inferred.  |
| `DOCLYTICS_DOCTYPE`       | `doclytics_doctype` | No      | 1                                            | :warning: **Experimental**: Mode of operation. <br/>  0 = NoAnalyze(Doclytics does nothing for this field type), 1 = NoCreate (Doclytics does not create custom fields automatically in Paperless), 2 = Create (Doclytics automatically creates custom fields that do not exist in Paperless). All fields will be created as type "Text" at the moment. In stable support, the type will be inferred. |
| `DOCLYTICS_CORRESPONDENT` | `doclytics_correspondent` | No      | 1                                            | :warning: **Experimental**: Mode of operation. <br/> 0 = NoAnalyze(Doclytics does nothing for this field type), 1 = NoCreate (Doclytics does not create custom fields automatically in Paperless), 2 = Create (Doclytics automatically creates custom fields that do not exist in Paperless). All fields will be created as type "Text" at the moment. In stable support, the type will be inferred.  |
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
flat list of keys: see [example/doclytics.toml](example/doclytics.toml).

* Doclytics reads the file named by `DOCLYTICS_CONFIG`, else `./doclytics.toml` in the working directory if it exists
  (`/usr/doclytics/doclytics.toml` in the Docker image). No file: environment variables only, as before.
* An environment variable that is set (even to an empty value) overrides the file's key.
* An unknown key, a nested table, or a `DOCLYTICS_CONFIG` file that cannot be read stops doclytics at startup with exit code 1.
* Keys must be lower case. Values may be strings, integers or booleans (`ollama_port = 11434`, `doclytics_zdr = true`).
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
2. One small LLM call per page returns that page's fingerprint: printed page number, sender, recipient, date, reference number, subject, and whether the page opens or closes a document. The call sends the first 1500 and the last 700 characters of a longer page. A page without letters or digits counts as blank and needs no call. If the LLM fails on a page, the page's first words stand in for the fingerprint; if it fails twice on more than one page in ten (on any page of a scan under ten pages), the document is not split.
3. One LLM call over the fingerprints, one line per page, returns the page groups as JSON, for example `[[1,2],[3]]`. The answer must name every page exactly once, and may put pages together that are apart or in another order only where the printed page numbers continue each other (`1/2`, then `2/2`). Pages of a group that the LLM lists as scanned are put in the order of their printed numbers (`3/5, 5/5, 4/5` becomes `3/5, 4/5, 5/5`); pages without a total, or behind a page without a number, stay as scanned. Any other answer is invalid: the LLM is asked once more, then the document is left unchanged.
4. A single group leaves the document untouched and processed as usual. Two or more groups are split with paperless's `bulk_edit`: method `split` when every group is a run of consecutive pages, else `edit_pdf`, which puts pages that were scanned out of order back into one document, in reading order.

The calls can take minutes on a long scan. doclytics then reads the document again: if its file or text changed meanwhile it is not split and stays untagged for a later run; if you set `tagged` meanwhile it is left alone.

**Context size:** the prompts are built to fit a 4096-token context, whatever the length of the scan. A page prompt has up to about 3,000 characters, and the grouping prompt at most 8,000 (about 3,200 tokens); longer scans get shorter lines per page. A larger context works the same way. Text in scripts that need about one token per character, such as Chinese or Japanese, needs a context of about 10k. A thinking model also needs room to think: set `LLM_REASONING_EFFORT=none` or give it a larger context. A scan of n pages takes n+1 LLM calls, a few more when an answer is invalid.

When paperless accepts the split, doclytics leaves a note on the original: `doclytics: split into pages 1,2,3-5 (task <id>)`. A document put together from pages that were apart reads `3+7+5`. The parts do not inherit notes, so the note marks the original only. A later run that meets the original again checks that task: while it still runs the original is skipped, after it succeeded the original is processed as usual without a split check (say after its `tagged` field was set to false), and after it failed the split check runs again.

doclytics waits up to two minutes for paperless's split task (paperless 3 queues it), then marks the original as `tagged` and does nothing else with it. It waits because the parts copy the original's custom fields when the task runs. If it does not see the task finish, the original stays untagged until a later run. In webhook mode that is the next start of doclytics; the parts arrive through the webhook as usual. Paperless consumes the split documents as new documents named `<title> (split n)`, with files named `<id>_<first>-<last>.pdf`; after `edit_pdf` they keep the original's title and the files are named `<id>_edit_<n>.pdf`. They carry the original's custom fields and the tags, document type, correspondent and storage path that paperless did not match by itself (next paragraph), so doclytics processes them like any new document: through the webhook, or on the next run. Their pages were grouped once, so the split check skips them, also when you split a document by hand in paperless. A PDF you edited by hand into a new document is checked, unless its original was deleted or the token may not read it: then doclytics takes it for a part.

Paperless matched the document type, correspondent, storage path and tags of a mixed scan from all its pages, so they fit one part at most. Just before the split doclytics clears those values on the original: the ones whose paperless entry has a matching rule or uses automatic matching. The parts then inherit none of them, and paperless matches each part by its own text before its *Document Added* workflows run. Values without a matching rule stay and are inherited, as are inbox tags and custom fields. A value with a matching rule that you, a mail rule or a workflow set cannot be told apart and is cleared too. A parent tag goes when all its child tags on the document go, and stays when one of them stays, because paperless adds and removes nested tags together. The original stays without the cleared values after the split; the log names their ids. If paperless refuses the split or its task fails while doclytics waits, they are put back. If the task fails later, or paperless's answer to the split request is lost (the split may still run), they are not. After a lost answer doclytics leaves its note without a task, so that a later run does not split the scan twice but processes the original as one document.

Safeguards:

* Start with `DOCLYTICS_SPLIT_DOCUMENTS=dry-run`: the log lists `Document <id>: would split into pages 1-2,3 (dry run)` and nothing changes.
* Documents with more than 60 pages are skipped: the grouping prompt would have too little room per page.
* The original is kept unless `DOCLYTICS_SPLIT_DELETE_ORIGINAL=true`. Paperless then deletes it once the split documents are consumed.
* Errors are logged and the document is left as it is. A split task that fails in paperless is logged when doclytics sees it, then the original is processed as one document.

Limits: the split is only as good as the LLM's reading of the page text. The grouping prompt asks to keep a cover letter with the pages it encloses, but the LLM may still separate them. Run dry-run on a batch before turning it on. On real scans of 9, 11 and 40 pages `gemma4:12b-it-qat` found nearly every boundary, at a context of 4096 and of 32k. It tends to split too much: an enclosure with its own date and reference often becomes its own document. With pages out of order about two answers in three were right. The paperless token needs the add-document permission, may add notes, must be able to read the tasks it starts and should be able to view tags, document types, correspondents and storage paths (those it cannot see count as set by hand), and with `DOCLYTICS_SPLIT_DELETE_ORIGINAL=true` it also needs delete permission and must own the document. For a scan with pages out of order (`edit_pdf`) it must own the document in any case; otherwise paperless refuses, doclytics logs the error and processes the scan as one document. `split` and `edit_pdf` were tested live on paperless-ngx 3.6; for 2.20 `edit_pdf` is written against the source only.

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

## Long documents

Metadata, tag, document type and correspondent prompts are fitted to the model's context, with a quarter of it kept free for the answer (the [split check](#splitting-multi-document-scans) fits 4096 tokens by itself). A document that does not fit is sent as its first pages plus about its last page, with `[...]` in between.

* **Ollama:** doclytics loads the model and reads the context it really runs with from `/api/ps`, before each prompt. That is `OLLAMA_CONTEXT_LENGTH`, the model's `num_ctx`, or Ollama's default for your VRAM. Where it is not reported (older versions, `OLLAMA_KEEP_ALIVE=0`), doclytics logs a warning and sends documents whole: set `LLM_CONTEXT_TOKENS`.
* **Other backends:** set `LLM_CONTEXT_TOKENS`. Without it documents are sent whole.
* Tokens are estimated from the characters, on the high side. If the backend still refuses a metadata or tag prompt (400 or 413), doclytics tries again with half the text, then a quarter.

### Documents that fail

When a document gets no metadata (the prompt is refused at every size, the answer is no usable JSON, or paperless rejects the metadata), doclytics logs the reason and leaves a note on it: `doclytics: failed 1x, next try from 2026-12-21: <reason>`. Runs before that date skip the document. The wait is 2 days, then 4, 8, 16 and at most 30. A new failure replaces the note and a success deletes it.

* To try a document at once, delete its note. Do that too after you fixed a setting that made documents fail.
* If the LLM backend is unreachable, over its limits (429, 402), failing at its gateway (502, 503) or does not answer a tiny test request either, the document is not to blame: it gets no note and the next run tries it again. The same goes for an unreachable paperless.
* The paperless token needs permission to add and delete notes.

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
You can pass a prompt like this [Example Prompt](example/example.prompt) to generate metadata. Json is automatically extracted
from the LLM's answer, however it is recommended to explicitly specify that you want json returned, especially for smaller
models or else you might not get any parseable json back at all. 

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

`/config` edits the model (`llm_model`), the prompt (`base_prompt`) and the four field modes (`mode`,
`doclytics_tags`, `doclytics_doctype`, `doclytics_correspondent`) in the [config file](#config-file):

* Saving checks the modes are 0, 1 or 2 and that the provider lists the model, then rewrites only those keys in the
  file. Other keys and comments stay. A value left empty removes the key, so its default applies.
* Changes apply from the next document, no restart needed.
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