# Doclytics

![Doclytics Logo(created by Dall E)](doclytics-logo.webp)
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


| Environment Variable      | Required | Default Value                                | Description                                                                                                                                                                                                                                                                                                                                                                                           |
|---------------------------|---------|----------------------------------------------|-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `PAPERLESS_TOKEN`         | Yes     | None                                         | The authentication token for accessing the Paperless API.                                                                                                                                                                                                                                                                                                                                             |
| `PAPERLESS_BASE_URL`      | Yes     | None                                         | The base URL for the Paperless API.                                                                                                                                                                                                                                                                                                                                                                   |
| `PAPERLESS_FILTER`        | NO      | "NOT tagged=true"                            | Filter string that filters the documents to be fetched from paperless                                                                                                                                                                                                                                                                                                                                 |
| `LANGUAGE`                | No      | "EN"                                  | Allow to use translated base prompts (Support: EN, DE)                                                                                                                                                                                                                                                                                                                                                |
| `LLM_BASE_URL`            | No      | `http(s)://OLLAMA_HOST:OLLAMA_PORT/v1`       | Base URL of any OpenAI-compatible chat-completions API (Ollama, OpenRouter, vLLM, LM Studio). Doclytics calls `LLM_BASE_URL/chat/completions`. |
| `LLM_API_KEY`             | No      | None                                         | API key, sent as `Authorization: Bearer`. Needed for hosted providers such as OpenRouter; leave unset for a local Ollama. |
| `LLM_MODEL`               | No      | `OLLAMA_MODEL`                               | Model name as the provider spells it, e.g. `openai/gpt-4o-mini` on OpenRouter or `llama3.1:8b` on Ollama. |
| `DOCLYTICS_ZDR`           | No      | "false"                                      | `true`: only route to OpenRouter zero-data-retention endpoints. A model without one fails instead of falling back. See [LLM providers](#llm-providers). |
| `OLLAMA_HOST`             | No      | "localhost"                                  | Hostname of the Ollama service. Only used when `LLM_BASE_URL` is unset. |
| `OLLAMA_PORT`             | No      | "11434"                                      | Port of the Ollama service. Only used when `LLM_BASE_URL` is unset. |
| `OLLAMA_SECURE_ENDPOINT`  | No      | "false"                                      | Whether to use HTTPS (`true`) or HTTP (`false`) for Ollama. Only used when `LLM_BASE_URL` is unset. |
| `OLLAMA_MODEL`            | No      | "llama2:13b"                                 | Model to use when `LLM_MODEL` is unset. |
| `BASE_PROMPT`             | No      | see [Example Prompt](example/example.prompt) | Prompt given to the model, for requesting metadata.<br/> Should contain the custom fields in paperless that you want doclytics.                                                                                                                                                                                                                                                                       |
| `LOG_LEVEL`               | No      | INFO                                         | Log level                                                                                                                                                                                                                                                                                                                                                                                             |
| `MODE`                    | No      | 0                                            | :warning: **Experimental**: Mode of operation. <br/>  0 = NoAnalyze(Doclytics does nothing for this field type), 1 = NoCreate (Doclytics does not create custom fields automatically in Paperless), 2 = Create (Doclytics automatically creates custom fields that do not exist in Paperless). All fields will be created as type "Text" at the moment. In stable support, the type will be inferred. |
| `DOCLYTICS_TAGS`          | No      | 0                                            | :warning: **Experimental**: Mode of operation. <br/> 0 = NoAnalyze(Doclytics does nothing for this field type), 1 = NoCreate (Doclytics does not create custom fields automatically in Paperless), 2 = Create (Doclytics automatically creates custom fields that do not exist in Paperless). All fields will be created as type "Text" at the moment. In stable support, the type will be inferred.  |
| `DOCLYTICS_DOCTYPE`       | No      | 0                                            | :warning: **Experimental**: Mode of operation. <br/>  0 = NoAnalyze(Doclytics does nothing for this field type), 1 = NoCreate (Doclytics does not create custom fields automatically in Paperless), 2 = Create (Doclytics automatically creates custom fields that do not exist in Paperless). All fields will be created as type "Text" at the moment. In stable support, the type will be inferred. |
| `DOCLYTICS_CORRESPONDENT` | No      | 0                                            | :warning: **Experimental**: Mode of operation. <br/> 0 = NoAnalyze(Doclytics does nothing for this field type), 1 = NoCreate (Doclytics does not create custom fields automatically in Paperless), 2 = Create (Doclytics automatically creates custom fields that do not exist in Paperless). All fields will be created as type "Text" at the moment. In stable support, the type will be inferred.  |
| `DOCLYTICS_WEBHOOK_TOKEN` | No      | None                                         | Shared secret for the webhook server. Set it to run doclytics as a server, see [Webhook mode](#webhook-mode). Unset: doclytics processes pending documents once and exits. |
| `DOCLYTICS_PORT`          | No      | 3000                                         | Port of the webhook server.                                                                                                                                                                                                                                                                                                                                                                           |



Make sure to set the required environment variables (`PAPERLESS_TOKEN` and `PAPERLESS_BASE_URL`) before running the application. Optional variables have default values and will use those defaults if not explicitly set.
For Development these should be defined in a `.env` file located at the root of your project directory.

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
You can pass a prompt like this [Example Prompt](example/example.prompt) to generate metadata. Json is automatically extracted
from the LLM's answer, however it is recommended to explicitly specify that you want json returned, especially for smaller
models or else you might not get any parseable json back at all. 

If you want to explicitly reanalyze a specific document, the easiest way would be to set the `tagged` custom field to 
false in the UI.


### Webhook mode

By default doclytics processes every document matching `PAPERLESS_FILTER` once and exits (run it on a schedule).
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

## Contributing

Contributions are encouraged! If you're interested in enhancing Doclytics, please fork the repository, create a feature branch, and submit a pull request. For substantial changes or enhancements, opening an issue for discussion is recommended.

## License

Doclytics is released under the [MIT License](https://choosealicense.com/licenses/mit/).