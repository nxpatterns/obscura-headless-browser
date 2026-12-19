`obscura mcp` exposes obscura as a Model Context Protocol server so MCP-capable clients (Claude Desktop, Claude Code, etc.) can drive it.

## Run

Stdio (default, for direct client integration):

```bash
obscura mcp
```

HTTP (for remote or shared use):

```bash
obscura mcp --http --port 3000
```

The HTTP transport binds `127.0.0.1` by default. Bind all interfaces with `--host` for a container or sidecar deployment:

```bash
obscura mcp --http --host 0.0.0.0 --port 3000
```

With stealth and proxy:

```bash
obscura mcp --stealth --proxy http://proxy.example.com:8080
```

## Security

The HTTP transport has no built-in auth, so anyone who can reach the port can drive the browser. Two guards ship for the HTTP transport:

- **Origin allowlist.** Set `OBSCURA_MCP_ALLOWED_ORIGINS` to a comma-separated list of allowed `Origin` values. When set, a browser request from an unlisted origin is refused with `403` before it can drive the server, which blocks a malicious page from POSTing to a loopback MCP port. Native, non-browser clients send no `Origin` and are always allowed. Unset (the default) keeps the permissive behavior.
- **Body cap.** A single request body is capped at 16 MiB, so an unauthenticated caller cannot force a large allocation with an oversized `Content-Length`.

```bash
OBSCURA_MCP_ALLOWED_ORIGINS="https://app.example.com" obscura mcp --http --host 0.0.0.0
```

When you expose the HTTP transport beyond loopback, set the allowlist and put it behind a reverse proxy or network isolation that enforces auth.

### Local file access

Tools that read local files are off by default. The agent driving the server reads untrusted pages, and a page can try to talk it into attaching `~/.ssh/id_rsa` to a form. `browser_upload_file` only works when the server is started with an upload directory, and only for regular files inside it:

```bash
obscura mcp --upload-dir ~/agent-uploads
# or
OBSCURA_UPLOAD_DIR=~/agent-uploads obscura mcp
```

Paths must be absolute and must not contain `..`. Each path is canonicalized (symlinks resolved) and refused if the result is outside the upload directory.

## Tools exposed

The server keeps a live browser session, so tools operate on the current page rather than taking a URL each call. Navigate first, then read or act.

Navigation and lifecycle:

- `browser_navigate`, `browser_back`, `browser_forward`, `browser_reload`, `browser_close`

Read the page:

- `browser_snapshot`: accessibility/DOM snapshot of the current page.
- `browser_markdown`, `browser_links`, `browser_extract`: page as markdown, link list, or structured content.
- `browser_interactive_elements`, `browser_detect_forms`: actionable elements and form fields.
- `browser_get_attribute`, `browser_count`, `browser_search`: read an attribute, count matches, find text.

Interact:

- `browser_click`, `browser_fill`, `browser_fill_form`, `browser_type`, `browser_press_key`, `browser_select_option`, `browser_scroll`
- `browser_upload_file`: attach files to an `<input type=file>` (needs `--upload-dir`, see [Local file access](#local-file-access)).

Example `tools/call` arguments for `browser_upload_file`:

```json
{
  "name": "browser_upload_file",
  "arguments": {
    "selector": "input[name=attachments]",
    "paths": ["/home/me/agent-uploads/report.pdf", "/home/me/agent-uploads/photo.jpg"]
  }
}
```

The files become real `File` objects in the input's `FileList`, and the page receives trusted `input` and `change` events, as with a user selection. Pass `ref` from `browser_snapshot` instead of `selector` if you have one. More than one path requires the input's `multiple` attribute. The result lists each file's name, size, and MIME type:

```
Attached 2 file(s) to 'input[name=attachments]':
- report.pdf (48213 bytes, application/pdf)
- photo.jpg (102400 bytes, image/jpeg)
```

CDP clients already have uploads through `DOM.setFileInputFiles`: Playwright `locator.setInputFiles()` and Puppeteer `elementHandle.uploadFile()` work against `obscura serve`. That path reads the paths the client sends and is not restricted by `--upload-dir`.

Wait and run JS:

- `browser_wait_for`, `browser_wait_for_text`, `browser_evaluate`

Diagnostics:

- `browser_network_requests`, `browser_console_messages`

Cookies and storage:

- `browser_get_cookies`, `browser_set_cookie`, `browser_clear_cookies`, `browser_storage_state`, `browser_set_storage_state`

Tabs:

- `browser_tab_new`, `browser_tab_list`, `browser_tab_switch`, `browser_tab_close`

## Claude Desktop

Edit `~/Library/Application Support/Claude/claude_desktop_config.json` (macOS) or `%APPDATA%\Claude\claude_desktop_config.json` (Windows):

```json
{
  "mcpServers": {
    "obscura": {
      "command": "/path/to/obscura",
      "args": ["mcp"]
    }
  }
}
```

Restart Claude Desktop. The obscura tools appear in the tool list.

## Claude Code

```bash
claude mcp add obscura /path/to/obscura mcp
```

## With stealth in config

```json
{
  "mcpServers": {
    "obscura": {
      "command": "/path/to/obscura",
      "args": ["mcp", "--stealth"]
    }
  }
}
```
