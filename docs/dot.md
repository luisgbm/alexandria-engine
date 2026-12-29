# Connect Dot to Alexandria

In ChatGPT, open **Plugins → + → Add custom MCP server** if your account has permission.
Use your HTTPS admin origin with the path `/mcp`, for example
`https://admin.example.org/mcp`. Select OAuth with dynamic client registration.
Leave the client ID and secret blank. Review the tools and connect privately.
If prompted when you first use a tool, sign in to Alexandria with your passkey
and select **Conectar ChatGPT** within five minutes of sign-in.

Only approve a connection you just initiated in your own account. Anyone who can
use this connection can read and edit articles across the instance. Never paste a
publishing API key in a chat. Revoke the **ChatGPT · Dot** entry in **Segurança →
Chaves de API** to disconnect it. Admin recovery clears these grants too.

## Editorial flow

Try asking Dot:

> Crie um rascunho privado com o título “Teste editorial” e um parágrafo.
> Use a imagem anexada como destaque. Envie o link de aprovação e aguarde.

1. `create_draft` returns a blank article, ID and revision.
2. `upload_image` takes one ChatGPT file and returns a library path. Use a JPEG,
   PNG or WebP up to 8 MiB, 16 megapixels and 6000 pixels per side.
3. `update_article` saves title and HTML against the latest revision. Omitted
   categories, local publication date and featured image fields are preserved.
4. `preview_article` returns the saved content, review ID and private approval URL.
   Open the URL yourself. Check the article, then choose **Aprovar esta versão**
   only when ready. Closing the dialog without approving keeps it private.
5. Ask Dot to run `publish_article` with that review ID. Approval is single-use,
   bound to this connection, draft revision and current release. Reviews expire
   30 minutes after creation or on service restart. Request a fresh preview if
   the content or active release changes. After a timeout, check **Publicações**
   before requesting another publication.

## Operators

The admin service exposes Streamable HTTP JSON responses at POST `/mcp`.
Initialization, ping and tool discovery are public. Calls require a Bearer
credential. OAuth grants are MCP-only. Existing REST keys can also call MCP,
but retain their original direct publishing privileges via REST.
The public client supports only ChatGPT's stable callback, S256 PKCE and
the instance's MCP resource. Codes expire after two minutes. Access tokens last
an hour and rotating refresh credentials expire after 30 days of inactivity.
Keep authorization requests, credentials, signed download URLs and request
bodies out of logs.

For a portable systemd instance, install the optional image worker on the host
as part of the upgrade, before restarting the admin service:

```sh
sudo bash ops/install-dot-images.sh INSTANCE ops/dot-image.py
```

Repeat after restoring to a new host. The Linux admin service keeps its
loopback-only IP policy. A Unix socket owned by the service account starts a
short-lived, unprivileged Python process for each file. It accepts direct HTTPS
downloads from supported OpenAI file hosts only. Redirects, private addresses
and oversized files are refused. The engine decodes and re-encodes uploads.
If delivery uses an unsupported host, upload through the admin library and
supply its local path to Dot.

See [ChatGPT plugin setup](https://developers.openai.com/plugins/deploy/connect-chatgpt)
and [file parameters](https://developers.openai.com/plugins/reference).
