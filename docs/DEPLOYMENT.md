# Deployment & Operations Guide (`rusty-nimji`)

---

## 1. Building an Optimized Release Binary

```bash
cd rusty-nimji
cargo build --release
```

Output binary:
- Windows: `target/release/rusty-nimji.exe`
- Linux / macOS: `target/release/rusty-nimji`

No Node.js or external TLS libraries (OpenSSL) are required — `rusty-nimji` compiles with `rustls` into a single standalone executable.

---

## 2. Production Security Checklist

1. **Always set `API_KEY`** when binding beyond `127.0.0.1` or exposing through a reverse proxy:
   ```env
   API_KEY=replace-with-a-long-random-secret
   ```
2. **Restrict `CORS_ORIGINS`** to your actual frontend origins:
   ```env
   CORS_ORIGINS=https://app.yourdomain.com,https://admin.yourdomain.com
   ```
3. **Keep `ALLOW_ENV_SYNC=false`** in production unless you intentionally want `POST /api/v1/auth/sync` to overwrite `.env` on disk. Even with `ALLOW_ENV_SYNC=false`, you can hot-swap cookies in memory at runtime via `POST /api/v1/auth/sync` (authenticated with `API_KEY`).
4. **Proxy from your web backend (recommended):** In Next.js / Express / Go / Rust web backends, forward browser requests through your server route so `API_KEY` is never shipped in client-side JavaScript.
5. **Clean up generated/searched images periodically:** Images accumulate under `IMAGE_DIR/generated` and `IMAGE_DIR/searched`. Schedule a periodic cleanup (e.g. delete files older than 24–72 hours).

---

## 3. Reverse Proxy Configuration (SSE-Safe)

### Nginx

Important: disable buffering for `/api/v1/chat/stream` so SSE `event: token` frames stream immediately to browsers.

```nginx
server {
    listen 443 ssl http2;
    server_name nimji-api.yourdomain.com;

    client_max_body_size 25m;

    location /api/v1/chat/stream {
        proxy_pass http://127.0.0.1:8787;
        proxy_http_version 1.1;
        proxy_set_header Connection "";
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_buffering off;
        proxy_cache off;
        proxy_read_timeout 300s;
    }

    location / {
        proxy_pass http://127.0.0.1:8787;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_read_timeout 300s;
    }
}
```

### Caddy

```caddyfile
nimji-api.yourdomain.com {
    reverse_proxy 127.0.0.1:8787 {
        flush_interval -1
    }
}
```

---

## 4. Running as a Background Service

### Linux (`systemd`)

Create `/etc/systemd/system/rusty-nimji.service`:

```ini
[Unit]
Description=Rusty Nimji Gemini Web API
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
WorkingDirectory=/opt/rusty-nimji
ExecStart=/opt/rusty-nimji/rusty-nimji
Restart=on-failure
RestartSec=5
Environment=RUST_LOG=info

[Install]
WantedBy=multi-user.target
```

Enable & start:
```bash
sudo systemctl daemon-reload
sudo systemctl enable --now rusty-nimji
sudo journalctl -u rusty-nimji -f
```

### Windows (PowerShell / NSSM / Task Scheduler)

Run directly from PowerShell:
```powershell
cd C:\path\to\rusty-nimji
.\target\release\rusty-nimji.exe
```

For unattended startup on Windows Server, register `target\release\rusty-nimji.exe` with `WorkingDirectory` set to `C:\path\to\rusty-nimji` via Windows Task Scheduler (At startup) or [NSSM](https://nssm.cc/).

---

## 5. Keeping Sessions Alive & Zero-Downtime Rotation

- Leave `KEEPALIVE_ENABLED=true` and `KEEPALIVE_INTERVAL_MINUTES=10`. Every 10 minutes, `rusty-nimji` calls `accounts.google.com/RotateCookies` + `batchexecute` and merges rotated `Set-Cookie` values in memory.
- Monitor `GET /api/v1/auth/status` from your health checks or dashboard.
- If Google ever revokes the browser session (`signed_in: false`), refresh without restarting by calling `POST /api/v1/auth/sync` from the **Rusty Nimji Auth Bridge** extension (or via `curl` with your `API_KEY`).
