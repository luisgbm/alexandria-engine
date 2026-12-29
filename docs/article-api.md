# Article REST API

Use the HTTPS **admin** origin for the intended environment. Sign in with a passkey
and open **Segurança → Chaves de API**. Within five minutes of signing in, name
the integration and select **Gerar chave de API**. Copy the token before closing
the dialog. Only a hash is stored. Use a separate key per integration.

Each key grants all five operations for any non-trashed article in this instance,
including publication. Keys cannot administer the portal or edit pages. They
remain valid until revoked under **Revogar chave** or cleared by administrator
recovery. Revocation blocks new requests and invalidates preview image links.
Work already accepted may finish.

Send `Authorization: Bearer <token>` on every API call. Keep credentials out of
URLs, client-side scripts and logs. Server clients can omit Origin and cookies.
Missing or invalid credentials return 401.

| Operation | Request | Result |
| --- | --- | --- |
| create_draft | POST /api/v1/articles without a body | 201 with metadata, html and revision for a blank article |
| upload_image | POST /api/v1/images with multipart field image | A local path for featured_image or HTML |
| update_article | PUT /api/v1/articles/{id} with JSON | Saved article with sanitized HTML and a new revision |
| preview_article | GET /api/v1/articles/{id}/preview | Standalone html, revision and expected_active |
| publish_article | POST /api/v1/articles/{id}/publish with JSON | Builds, validates and activates the release, returning active |

## Example with Bash, curl and jq

Supply the token in `ALEXANDRIA_API_KEY` from your secret store. Upload JPEG,
PNG or WebP up to 8 MiB, 16 megapixels and 6000 pixels per side.

```bash
set -eu
base=https://admin.example.org/api/v1
api() {
  curl --fail-with-body -sS -H "Authorization: Bearer $ALEXANDRIA_API_KEY" "$@"
}
draft=$(api -X POST "$base/articles")
article="$base/articles/$(jq -er '.metadata.id' <<<"$draft")"
image=$(api -F image=@illustration.png "$base/images")
edit=$(jq --arg path "$(jq -er '.path' <<<"$image")" '{
  revision, title:"My article", html:"<p>First paragraph.</p>",
  auto_permalink:true, categories:.metadata.categories,
  published_local:.metadata.original_published_local,
  featured_image:$path, featured_image_alt:"A sunrise", featured_image_caption:""
}' <<<"$draft")
saved=$(api -X PUT --json "$edit" "$article")
preview=$(api "$article/preview")
jq -er '.html' <<<"$preview" > preview.html
```

Review the private preview locally. Its image URLs grant temporary access for
120 seconds. Request a fresh preview if needed. The PUT replaces editable fields.
Use category slugs and local site time in `YYYY-MM-DD HH:MM:SS` format. Use
`null` for no featured image. For a permanent published URL, send the existing
`permalink` instead of requesting automatic generation.

Run the following only after approving the preview. If publishing is disabled,
`expected_active` is null. If the revision or active release changes, review
again before publishing. A stale draft revision returns 409.

```bash
payload=$(jq -e 'select(.expected_active != null) | {revision,expected_active}' <<<"$preview")
api --json "$payload" "$article/publish"
```
