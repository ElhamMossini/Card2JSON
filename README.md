# Card2JSON

Send a photo of a business card and get the information printed on it back as clean **JSON**.

Card2JSON is a small web service written in Rust (it has no user interface). It asks an AI model that can read images to read the photo and returns the result as JSON. Where you use that JSON (your own app, a spreadsheet, a database, etc.) is up to you.

| Endpoint | What it does |
|---|---|
| `POST /v1/card` | Business card photo → JSON |
| `GET /v1/results`, `GET /v1/results/{id}` | Lists / returns earlier results |
| `GET /health` | Is the service running? `{"status":"ok"}` |

## Requirements

- An OpenAI-compatible (`/chat/completions`) AI model that **can read images**: its URL, API key and model name.
- Either **Docker** or **Rust** to run the service.

## Settings (`.env`)

```bash
cp .env.example .env
```

Open `.env` and fill in at least these three lines:

| Variable | Required | Description |
|---|---|---|
| `LLM_BASE_URL` | yes | Model URL, e.g. `https://llm.example.com/v1` |
| `LLM_API_KEY` | yes | Model API key |
| `LLM_MODEL` | yes | Model name |
| `API_BIND_ADDR` | no | Address to listen on (default `127.0.0.1:8090`) |
| `API_ACCESS_KEY` | no | If set, every request must send an `X-API-Key` header |
| `API_DATA_FILE` | no | File where results are stored (default `data/kartvizit-api.json`) |
| `LLM_TIMEOUT_SECS` | no | Maximum seconds to wait for the model (default 90) |
| `LLM_MAX_RETRIES` | no | How many times to retry when the model is busy (default 3) |
| `RUST_LOG` | no | Log detail: `info` or `debug` |

`.env` is listed in `.gitignore`, so it is never pushed to GitHub. Do not share it with anyone.

## Running

### With Docker

```bash
docker compose up -d --build
curl http://127.0.0.1:8095/health
```

The service runs at `http://127.0.0.1:8095` (the host port can be changed in `docker-compose.yml`). Results are kept in the `./data` folder. To stop it: `docker compose down`.

### With Rust

```bash
cargo run --release
```

The service runs at `http://127.0.0.1:8090`. Tests: `cargo test`.

## Usage: `POST /v1/card`

The body is `multipart/form-data` with the field name `file`. JPEG, PNG or WEBP; up to 4 files for the front and back of the same card.

```bash
curl -F file=@card.jpg http://127.0.0.1:8090/v1/card
```

Example response:

```json
{
  "id": 1,
  "account": {
    "type": "corporate",
    "name": "Bilvera Software",
    "description": "Kartvizit: Mohammad Elham Mossini. E-posta: elhammossini4@gmail.com. Telefon: +90 000 000 00 00 (iş). Adres: Ankara.",
    "phone_number": "+90 000 000 00 00",
    "domain_name": "bilverasoftware.com",
    "tags": ["Yazılım", "Ankara"]
  },
  "card": {
    "full_name": "Mohammad Elham Mossini", "job_title": null, "company": "Bilvera Software",
    "phones": [{"type": "work", "number": "+90 000 000 00 00"}],
    "emails": ["elhammossini4@gmail.com"], "website": "bilverasoftware.com", "address": "Ankara",
    "social_links": [], "raw_notes": null,
    "tags": ["Yazılım", "Ankara"]
  },
  "model": "provider/model-name",
  "duration_ms": 3120
}
```

### Fields

- `id`: sequence number of the result (see "Results" below).
- `card`: everything printed on the card, as is: name, job title, company, phones, emails, website, address, social media. `raw_notes` is a note in Turkish about fields that were unreadable or doubtful.
- `account`: a short, one-line summary of the card:
  - `type`: `corporate` if the card has a company name, otherwise `individual`.
  - `name`: company name (or the person's name if there is none).
  - `description`: short text combining the person, job title and contact details (in Turkish).
  - `phone_number`: the work phone first, otherwise the mobile. A fax number is never used.
  - `domain_name`: taken from the website, or if there is none, from the email address (`ayse@example.com` → `example.com`). Free email providers such as Gmail or Hotmail are never used.
  - `tags`: 3-6 Turkish tags taken from the text on the card (sector, services, city). Generic tags such as "Kartvizit" (business card) or "Şirket" (company) are dropped.
- `model`, `duration_ms`: which model was used and how many milliseconds the request took.

## Results

Every successful result is numbered 1, 2, 3, ... and stored:

```bash
curl http://127.0.0.1:8090/v1/results      # all, newest first
curl http://127.0.0.1:8090/v1/results/3    # result number 3
```

Each record looks like `{"id", "type": "card", "created_at", "result"}`; `result` is exactly the `POST /v1/card` response. Photos are not stored. At most 1000 results are kept; to reset, stop the service and delete the `data` folder.

## Errors

Every error is returned as JSON: `{"error": "<code>", "message": "<description>"}`.

| Status | `error` | When |
|---|---|---|
| 400 | `file_required` | The request has no `file` |
| 415 | `multipart_required` | The body is not form-data |
| 415 | `unsupported_image` | The file is not JPEG/PNG/WEBP |
| 400 / 404 | `invalid_id`, `not_found` | The result number is invalid or does not exist |
| 401 | `unauthorized` | `API_ACCESS_KEY` is set and the header is missing or wrong |
| 502 / 504 | `llm_error`, `llm_timeout`, `llm_bad_output` | The model returned an error or took too long |

## Security

- By default the service can only be reached from this computer (`127.0.0.1`).
- If you open it to other devices (`API_BIND_ADDR=0.0.0.0:8090`), you must set `API_ACCESS_KEY`. Requests must then send an `X-API-Key: <key>` (or `Authorization: Bearer <key>`) header. `GET /health` stays open without a key.

## Postman

Open `kartvizit-api.postman_collection.json` in Postman with **Import**. Under **Body → form-data**, set the type of the `file` row to **File**, choose the photo and press **Send**.

## Contact

Mohammad Elham MOSSINI · say.hello.elham@gmail.com

For bug reports and suggestions, open an *issue* on GitHub or send an email.

## License

MIT. See the [LICENSE](LICENSE) file for details.
