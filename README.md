# Pioneer Model Manager

Runs free local AI models on your own GPU or CPU for [Pioneer Engine](https://github.com/Grey-Wizard-Field-Guide/pioneer-engine)'s memory summaries, search by meaning, and optional voice dictation, with zero per-call API cost. Set it up through Pioneer's menu (**Settings > Model services > Local models** or **Dictation**), or run it standalone on a dedicated GPU machine.

[Website](https://pioneer-engine.com) · [Manual](https://pioneer-engine.com/manual/) · [Latest Release](https://github.com/Grey-Wizard-Field-Guide/pioneer-engine/releases/latest) · [Install via pioneer-engine](https://github.com/Grey-Wizard-Field-Guide/pioneer-engine)

## What It Does

Pioneer Model Manager picks the right profile for your hardware, shows you every file, size, and license up front, downloads only what you explicitly accept (verifying every file before keeping it), checks that your GPU works at startup, and runs your local models on this machine (`127.0.0.1` only by default).

- **Summaries:** Turns multi-day chat histories into layered summaries so fresh chats or different agents (Claude Code one day, Codex the next) can pick up where you left off.
- **Search by meaning:** Indexes saved conversations so you and your agents can find earlier decisions even when you don't remember the exact words.
- **Voice dictation (optional):** Downloads a local speech-to-text model (25 languages including English) so Pioneer's Editor can transcribe your voice offline.

**Install with Pioneer Engine:** Pioneer Model Manager comes with the Memory store. Install via [pioneer-engine](https://github.com/Grey-Wizard-Field-Guide/pioneer-engine), then turn on local models under **Settings > Model services > Local models** (or **Dictation** for voice).

## Downloads and Hardware

Optional local models use permissive open licenses and never download until you accept; the program refuses any license outside its allowed list.

| Feature | Download size | License |
| --- | --- | --- |
| **Summaries + search** (2 models + local runner) | ~3.4 GB total | Apache-2.0 / MIT |
| **Voice dictation** (optional, run by the Editor) | ~660 MB | CC-BY-4.0 |

**Hardware guidance:** For smooth local summaries and search, we suggest a GPU with at least **8 GB of VRAM** (a smaller card is not used; in tests on a 12 GB RTX 3080, both memory models together peaked around 6.0 GiB VRAM during long summaries, while 8 GB cards remain untested). Without a usable GPU, you can point Pioneer at any OpenAI-compatible endpoint with zero local GPU or RAM used, or fall back to CPU (works, though summaries and search indexing are heavy and slow).

**Local only by default:** Listens on `127.0.0.1:8706`. Serving another machine on a trusted private network requires explicit command-line flags and an owner-readable API key file (see the standalone CLI reference below).

---

## Technical Reference

<details>
<summary><strong>Exact pinned models, runner, and download verification</strong></summary>

| Use | Model / Runner | Size | License |
| --- | --- | --- | --- |
| Summaries and write-ups | Qwen3.5 4B (`Q4_K_M`) | 2.7 GB | Apache-2.0 |
| Search (embeddings) | Qwen3 Embedding 0.6B (`Q8_0`) | 0.6 GB | Apache-2.0 |
| Model runner | `llama.cpp` `b13559` (Vulkan build, `llama-server`) | 29 MB | MIT |
| Dictation (optional, run by Editor) | NVIDIA Parakeet TDT 0.6B v3 (ONNX by istupakov, int8) | 660 MB | CC-BY-4.0 |

- **Download safety:** Uses `https://` only. Writes to `<file>.part` (with resume when supported), rejects files exceeding pinned sizes, verifies pinned SHA-256 checksums, and moves files into place only after verification passes.
- **Profiles:** `gpu-8gb` (8 GB+ GPU via Vulkan) and `cpu` (processor only). `plan` picks automatically, or override with `--profile`.

</details>

<details>
<summary><strong>Standalone CLI usage (local or dedicated GPU machine)</strong></summary>

```sh
pioneer-modelmanager plan                  # show files, sizes, and licenses; downloads nothing
pioneer-modelmanager licences              # display bundled license texts
pioneer-modelmanager fetch --accept <id>   # accept licenses and download pinned files
pioneer-modelmanager serve                 # serve models on 127.0.0.1:8706
pioneer-modelmanager status                # check download and server state
pioneer-modelmanager remove                # delete downloaded model files
```

- **Data directory:** Override with `--data DIR` (default: `$XDG_DATA_HOME/pioneer-modelmanager`).
- **Serving another machine:** To listen beyond `127.0.0.1:8706` on a trusted private network, `--host <address>` requires both `--listen-beyond-loopback` and `--api-key-file <file>` (owner-readable only).

</details>

<details>
<summary><strong>Optional dictation model CLI (Parakeet TDT 0.6B v3)</strong></summary>

Downloads NVIDIA's **Parakeet TDT 0.6B v3** (ONNX conversion by istupakov, CC-BY-4.0 with NVIDIA attribution; 25 languages including English) as three SHA-256 verified files (~660 MB): `encoder-model.int8.onnx`, `decoder_joint-model.int8.onnx`, and `vocab.txt`.

Nothing downloads until you run `speech fetch --accept`. Model Manager stores the files in `<data>/speech/parakeet-tdt-0.6b-v3/` for Pioneer's Gateway Service to load; it does not run the speech model itself.

```sh
pioneer-modelmanager speech plan                  # show files, sizes, and license; downloads nothing
pioneer-modelmanager speech fetch --accept <id>   # accept license and download verified files
pioneer-modelmanager speech status                # check folder completeness and path
pioneer-modelmanager speech remove                # delete speech model and its acceptance
```

`pioneer-modelmanager remove` leaves the speech model intact; `speech remove` deletes only the speech model.

</details>

## Pioneer Engine Repositories

Pioneer Engine `0.1.0` consists of four Apache-2.0 repositories:

| Repository | Role |
| --- | --- |
| [pioneer-engine](https://github.com/Grey-Wizard-Field-Guide/pioneer-engine) | Front door: 1-line installer, `pioneer` setup menu, and unified releases |
| [pioneer-gateway](https://github.com/Grey-Wizard-Field-Guide/pioneer-gateway) | Browser Editor and local background service for running coding agents side by side |
| [pioneer-memory](https://github.com/Grey-Wizard-Field-Guide/pioneer-memory) | Local Memory store, Memory builder, and `dt` memory client |
| [pioneer-modelmanager](https://github.com/Grey-Wizard-Field-Guide/pioneer-modelmanager) *(this repo)* | Optional local model runner for summaries, search, and voice dictation |

## License

Apache-2.0 ([`LICENSE`](LICENSE)). Third-party notices and downloaded model attributions: [`NOTICE`](NOTICE), [`THIRD-PARTY.md`](THIRD-PARTY.md), and the notices bundled in each release archive.
