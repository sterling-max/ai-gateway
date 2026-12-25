<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/portal-dark.svg">
    <img src="docs/portal-light.svg" width="92" height="92" alt="AI Gateway portal">
  </picture>
  <h1>AI Gateway</h1>
  <p><strong>One Windows host. Text and image generation for your desktop apps.</strong></p>
  <p>Rust · Windows system tray · HTTPS · Local &amp; private LAN</p>
  <p>
    <a href="#quick-start">Quick start</a> ·
    <a href="#pair-an-app">Pair an app</a> ·
    <a href="#python-example">Python example</a> ·
    <a href="#http-api">HTTP API</a> ·
    <a href="#providers">Providers</a>
  </p>
</div>

AI Gateway lets your apps submit prompts, attach PNG references and receive text or generated images through a single HTTPS endpoint. Install Codex CLI once on the Windows host. Each client gets its own revocable gateway token and can run on a different operating system.

For example, a desktop publishing app can generate a book outline, request a cover illustration and send that illustration back for a description. The host keeps running when the app closes.

## How it works

```mermaid
flowchart LR
    A["Local app"] <-->|Loopback| G
    B["Paired LAN app"] <-->|Private subnet| G
    subgraph Host["Windows host"]
        G["HTTPS · 8741<br/>Token and permissions"] --> Q["Job queue<br/>One active job"]
        Q --> P["Provider adapter"]
        P --> C["Codex CLI<br/>Ephemeral session"]
        T["Tray menu"] -. Pair / revoke / pause .-> G
    end
    C <-->|Internet| O["OpenAI"]
    C --> R["Text or PNG"]
    R --> G
```

**Where does the data go?** The gateway runs locally. The Codex provider sends prompts and references to OpenAI using the host's signed-in CLI session. Jobs share that account's usage limits. Each request starts a fresh session. Pass any context you want to reuse in the next request.

## Quick start

### 1. Prepare the Windows host

Install Git, [Rust](https://rustup.rs/) with the MSVC toolchain, Visual Studio C++ Build Tools with the Windows SDK, and [Codex CLI](https://developers.openai.com/codex/cli/). Open PowerShell as the Windows user who will run the gateway.

```powershell
git clone https://github.com/sterling-max/ai-gateway.git
Set-Location ai-gateway
Get-Command codex.exe
codex login status
```

If needed, run `codex login` and complete sign-in before continuing.

### 2. Choose how to run it

| Goal | PowerShell command |
|---|---|
| Install, launch and start at sign-in | `.\Install.ps1 -StartAtSignIn` |
| Install and launch without adding a startup entry | `.\Install.ps1` |
| Run directly from the checkout | `cargo run --locked --release` |

Run only one instance. The installer builds the release with Cargo, copies it to `%LOCALAPPDATA%\Programs\AI Gateway` and adds a Start menu shortcut. No administrator rights are needed for installation. Look for the portal in the notification area, including hidden icons. The tray menu shows the address and queue counts.

Toggle **Start at sign-in** in the tray. To update, choose **Exit**, run `git pull --ff-only` and repeat the install command. Signing out stops the gateway.

### 3. Connect over the LAN

Local clients use `https://127.0.0.1:8741`. For another computer, connect both devices to the same trusted IPv4 subnet. The host checks the default adapter for an RFC 1918 address and the Windows **Private** network category. Restart the gateway after changing networks or if networking was unavailable at sign-in.

If Windows Firewall blocks access, run `.\Enable-LAN.ps1` in elevated PowerShell as the installing user. It allows TCP 8741 for the installed executable on the Private profile from LocalSubnet. `.\Enable-LAN.ps1 -Disable` disables that specific rule. Review Windows-created rules separately.

> [!IMPORTANT]
> Keep the gateway on a trusted network. Do not forward port 8741 to the internet. Optional mDNS discovery advertises `_ai-gateway._tcp.local.`. Always authenticate the host using the pairing code.

## Pair an app

1. Choose **Copy local pairing code** or **Copy LAN pairing code** from the tray.
2. Transfer the entire code privately. Only the latest code works, once, for five minutes. Avoid synced clipboards and clear the clipboard afterward.
3. Paste it into the client. In PageGarden, select **Gateway** and choose **Pair & use Gateway**.
4. Open **Paired applications** on the host. Each new pairing allows text, image generation and references. Toggle **Generate images** or **Attach references** independently, or choose **Revoke access** to invalidate the token and cancel its jobs.

**Pause and cancel requests** stops active and queued work and invalidates the pending pairing code. Resume from the tray to accept requests again.

## Integrate your own app

Use a native HTTP client or a desktop app's backend. The gateway rejects requests with an `Origin` header. Keep the token out of browser JavaScript and WebView storage. This API has its own request format and requires a small client adapter for apps built around the OpenAI SDK.

The pairing string has three fields separated by `#`.

```text
https://<IPv4>:8741#<SHA-256 of DER leaf certificate in hex>#<one-time secret>
```

Split the string locally. Before sending any HTTP request, verify the TLS peer against that exact fingerprint on every connection. Disable redirects. Send only the secret in the pairing body. Store the base URL, pin and returned bearer token together in OS-protected storage. Never log the full code or token. On a pin mismatch, stop and request a fresh code directly from the host.

### Python example

Install the client dependency with `python -m pip install "urllib3>=2,<3"`. Save this as `client.py` and run `python client.py`. This one-shot example keeps the token in memory. Revoke the demo entry afterward.

```python
import getpass
import ipaddress
import json
import re
import time
from urllib.parse import urlsplit

import urllib3

base, pin, secret = getpass.getpass("Pairing code: ").strip().split("#")
url = urlsplit(base)
host = ipaddress.IPv4Address(url.hostname)
if base != f"https://{host}:{url.port}" or url.port not in (8741, 18741):
    raise ValueError("Unexpected gateway URL")
if not re.fullmatch(r"[a-fA-F0-9]{64}", pin):
    raise ValueError("Expected a SHA-256 certificate fingerprint")

# The pinned leaf certificate is the trust anchor for this self-signed host.
pool = urllib3.HTTPSConnectionPool(
    str(host), port=url.port, assert_fingerprint=pin,
    cert_reqs="CERT_NONE", timeout=urllib3.Timeout(connect=5, read=75),
)

def request(method, path, body=None, token=None):
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    response = pool.request(
        method, path, headers=headers, retries=False, redirect=False,
        body=json.dumps(body).encode() if body is not None else None,
    )
    if response.status not in (200, 202):
        raise RuntimeError(f"Gateway HTTP {response.status}")
    return response.json()

token = request("POST", "/v1/pair", {"name": "Python demo", "code": secret})["token"]
job = request("POST", "/v1/responses", {"prompt": "Describe a winter garden."}, token)
path = "/v1/jobs/" + job["id"]
try:
    while job.get("status", "queued") in ("queued", "running"):
        time.sleep(1)
        job = request("GET", path, token=token)
except KeyboardInterrupt:
    request("DELETE", path, token=token)
    raise
if job["status"] != "completed":
    raise RuntimeError(job["error"] or job["status"])
print(job["result"])
```

To test without using a Codex account, start the [echo fixture](#testing) and use its pairing code. Port 18741 is reserved for that test. For a production client, accept only the gateway port and protect the pinned connection settings across launches.

## HTTP API

Use `Content-Type: application/json` for POST bodies. All routes except health and pairing require `Authorization: Bearer <token>`. Treat IDs as opaque strings scoped to the paired client.

| Method | Path | Successful response | Provider work |
|---|---|---|---|
| GET | `/v1/health` | 200 · `{"status":"ok"}` or `{"status":"paused"}` | Gateway only |
| POST | `/v1/pair` | 200 · `{"token":"…"}` | Gateway only |
| GET | `/v1/models` | 200 · `{"data":[{"id":"codex-default"}]}` | Static alias |
| POST | `/v1/files` | 200 · `{"id":"…"}` | Stores a PNG in memory |
| POST | `/v1/responses` | 202 · `{"id":"…"}` | Queues text generation or image analysis |
| POST | `/v1/images/generations` | 202 · `{"id":"…"}` | Queues PNG generation |
| GET | `/v1/jobs/{id}` | 200 · Job snapshot | Reads gateway state |
| GET | `/v1/jobs/{id}/events` | 200 · Server-sent events | Streams status changes |
| DELETE | `/v1/jobs/{id}` | 200 · Job snapshot | Cancels pending or running work |

### Request bodies

**Pair** with `{"name":"My desktop app","code":"<one-time secret>"}`. Use a nonblank client name of at most 48 UTF-8 bytes. Avoid ampersands, tabs, line breaks and null characters. Pairing is limited to 1 KiB.

**Generate text or images** using the same body shape on both generation routes. Only `prompt` is required. The endpoint determines the result type. Unknown fields, including `model`, are rejected.

```json
{
  "prompt": "Illustrate a small coastal garden in ink.",
  "refs": [],
  "file_ids": []
}
```

**Attach references** in either of two ways. Use standard base64 PNG bytes without a data URL prefix.

- For a single request, put base64 strings in `refs`.
- For reuse, POST `{"data":"<base64 PNG>"}` to `/v1/files` and put the returned IDs in `file_ids`. Uploading alone does not call the provider. Inline references are passed first.

### Completion and cancellation

By default, save the ID from the 202 response and poll the job about once a second. Alternatively, append exactly `?wait=true` to either generation route. It returns a 200 snapshot if the job finishes within about 60 seconds, otherwise a 202 ID. A 200 response can still describe a failed job.

```json
{
  "id": "example-job-id",
  "status": "completed",
  "result": "A winter garden is quiet beneath the frost.",
  "error": null
}
```

| Status | What the client should do |
|---|---|
| `queued`, `running` | Keep polling or listen for events. |
| `completed` | Read `result` as text or decode the base64 PNG according to the submission endpoint. |
| `failed` | Display `error`. Check host login, usage limits and provider output. |
| `cancelled` | Stop waiting. A cancelled job has no result. |

The SSE route sends JSON snapshots in `data:` frames when status changes, then closes after the terminal snapshot. It does not stream individual model tokens. If interrupted, fetch the existing job by ID. Disconnecting does not cancel it. DELETE leaves finished jobs unchanged. Cancellation cannot reverse usage already incurred.

### Limits and errors

| Resource | Limit |
|---|---|
| Execution | One running job, eight waiting slots, four outstanding jobs per client |
| Duration | 10 minutes per execution, excluding time in the queue |
| Input | 16 MiB JSON body including base64 overhead, 128 KiB UTF-8 prompt |
| References | Eight total, 10 MiB and 20 megapixels per PNG, 16 MiB combined decoded size |
| Output | 2 MiB text or 16 MiB PNG before base64 encoding |
| In-memory retention | Up to 12 uploads and 32 jobs globally. Uploads and finished jobs expire after roughly 10 minutes. Older finished jobs may be evicted sooner. |

Handle HTTP errors by status code. Error bodies may be empty. A submission can succeed even if its response is lost, so avoid automatic retries of POST requests.

| HTTP | Likely cause |
|---|---|
| 400 / 415 / 422 | Invalid input, missing JSON content type, malformed PNG or unsupported fields |
| 401 | Expired or used code, pairing while paused, missing or revoked token |
| 403 | Origin header present, disallowed LAN connection or missing client privilege |
| 404 | Unknown, expired or foreign job or file |
| 413 | Body or image limit exceeded |
| 429 | Queue, client or upload capacity exhausted |
| 503 | Gateway paused |

## Providers

**Codex CLI is the only production provider.** The host selects the adapter at startup in [main.rs](src/main.rs). The `codex-default` alias is static. Neither the models route nor the health check verifies sign-in, availability or account entitlements.

| Layer | Responsibility |
|---|---|
| [HTTP and queue](src/api.rs) | Authenticate clients, enforce permissions and limits, resolve files, schedule jobs and retain results. |
| [Provider interface](src/provider.rs) | Receive a prompt, decoded PNGs and a generation flag. Return text or a base64 PNG. |
| [Codex adapter](src/provider.rs) | Run `codex.exe exec` in a temporary directory, pass the prompt through stdin and attach references with `--image`. Read the final answer for text, or use the CLI thread ID to locate the generated PNG. |
| [Echo fixture](src/tests.rs) | Return the submitted prompt locally for transport and client tests. It cannot generate images. |

To add a provider, implement `Provider::run`, supply the adapter to `api::create` and update the static models response. Keep credentials on the host. Preserve the result format and ensure cancellation releases any subprocesses. Test text, references, image output, timeouts and cancellation. Runtime provider switching and automatic fallback are currently unsupported.

## Privacy and troubleshooting

The host stores its DPAPI-protected TLS identity, client names, permissions and token hashes under `%LOCALAPPDATA%\AI Gateway`. Jobs and uploaded references disappear on restart. The CLI may retain generated images under `CODEX_HOME/generated_images`. Provider retention is separate.

The adapter requests an ephemeral read-only session with memories, shell, apps, plugins and web search disabled. It runs under the signed-in Windows account. Only pair applications you trust.

| Symptom | Check |
|---|---|
| No tray icon | Check hidden icons and whether another instance already owns port 8741. |
| LAN pairing unavailable | Verify the default adapter, Windows Private profile, subnet and firewall. Restart after a network change. |
| Host address changed | Pair again with a fresh code. A DHCP reservation helps keep the address stable. |
| Health succeeds but jobs fail | Run `codex login status` as the host user. Check CLI compatibility, usage limits and image generation access. |

## Testing

From the repository root, run `cargo test --locked`, `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings`. Optional tests use explicit commands.

| Command | Purpose |
|---|---|
| `cargo test fixture -- --ignored` | Start a loopback echo server on port 18741 for five minutes. Read the one-time pairing string from `%TEMP%\ai-gateway-integration.txt`. Use synthetic data only. |
| `cargo test private_interface -- --ignored` | Check that the default Windows connection is Private. |
| `cargo test live -- --ignored --nocapture` | Exercise text, PNG generation and reference analysis using real host account usage. |
