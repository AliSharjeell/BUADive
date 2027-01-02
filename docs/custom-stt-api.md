# Custom STT API

BUA Dive can send spoken utterances to an OpenAI-compatible audio transcription endpoint instead of running a local speech model.

## Configure

1. Open **Settings → Voice → Custom STT API**.
2. Select **Custom API** under **Speech recognition backend**.
3. Set the complete transcription URL, for example:
   - OpenAI: `https://api.openai.com/v1/audio/transcriptions`
   - Any compatible hosted or self-hosted server: its full `/v1/audio/transcriptions` URL (redirects are not followed so credentials are never forwarded across hosts).
4. Set the model ID accepted by that provider (default: `whisper-1`) and an optional ISO language code.
5. Set the name of the environment variable that holds the Bearer API key (default: `BUADIVE_STT_API_KEY`).

The API key is read from the environment at request time and is never saved in BUA Dive's config file.

### Windows PowerShell

For the current session:

```powershell
$env:BUADIVE_STT_API_KEY = "YOUR_API_KEY"
```

To persist it for your Windows user:

```powershell
[Environment]::SetEnvironmentVariable("BUADIVE_STT_API_KEY", "YOUR_API_KEY", "User")
```

Restart BUA Dive after changing a persistent environment variable.

## Request format

The client sends a `multipart/form-data` `POST` with:
- `model`: configured model ID
- `file`: mono 16 kHz, 16-bit PCM WAV audio (`utterance.wav`)
- `language`: optional configured language

The request attaches `Authorization: Bearer <key>` when the configured environment variable is set. Additional HTTP headers can be supplied in the `voice.custom_stt_api.headers` map in `config.json`.

The endpoint must return a JSON object containing a string `text` field, matching OpenAI's transcription response format.

## Runtime behavior and limitations

- Voice Activity Detection (VAD) stays local.
- Utterances are transcribed in **batch mode** after a pause (or when hold-to-talk finishes), not streamed token-by-token. Local partial transcription and mid-utterance steering are unavailable while **Custom API** is selected.
- Microphone capture and local VAD continue while remote transcription runs on a dedicated background worker with a bounded queue (2 waiting utterances). If the provider falls behind and the queue fills, new utterances are dropped with a status message instead of growing memory unboundedly.
- Timeouts are clamped to 1–600 seconds. Stopping, muting, reloading, or switching microphones cancels in-flight HTTP requests immediately and joins the worker cleanly.
- Local STT remains the default for all installations.
