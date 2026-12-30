<div align="center">

<img src="assets/cursor.png" width="60" alt="ZTLDive">

# ZTLDive

**Your desktop. Your AI. Your workflow.**

ZTLDive is a desktop computer-use assistant built in Rust. It lets you control your computer with natural-language voice or text commands, while showing the actions it takes.

**Free to use — bring your own provider or API key.** ZTLDive does not charge a subscription fee. Your chosen AI provider may still charge for its API or model usage.

[Download](https://github.com/Idontlikeurmom/ZTLDive/releases) · [Issues](https://github.com/Idontlikeurmom/ZTLDive/issues) · [Model guide](MODELS.md) · [Build from source](#build-from-source)

<img src="assets/bua-dive-demo.gif" width="880" alt="ZTLDive performing desktop tasks">

</div>

## Meet Zential

**Zential** is the AI assistant inside ZTLDive. Give it a task by speaking or typing, then watch it interact with supported desktop applications.

Examples:
- “Open YouTube and find a Rust tutorial.”
- “Open Calculator and calculate 57 times 8.”
- “Find the Save button and click it.”
- “Draw a house with a red roof.”

Press **Alt+Shift+Space** to toggle voice input. Press **Esc** or use the stop control to cancel the current run.

## Free to use

ZTLDive itself is free. There is no ZTLDive subscription or per-task fee.

You can connect an existing supported provider account or configure an API connection. **Provider subscriptions, API usage, quotas and billing remain controlled by the provider.** A free ZTLDive download does not mean every connected model or API is free.

### AI providers

ZTLDive supports provider integrations including Codex, Claude Code, Antigravity, Cursor, OpenCode, Grok, Kiro and Pi, depending on the installed provider tools and account access.

For API connections, open **Settings → Providers** and choose an API-compatible provider. Available endpoint presets include:

- **OpenRouter** — enter your OpenRouter API key and a model ID available to your account.
- **NVIDIA NIM** — use the NVIDIA NIM endpoint, enter your API key and select a supported model.
- **Custom OpenAI-compatible endpoint** — configure your own compatible API URL, key and model.

Choose **Test connection** to check the configuration. Keep API keys private; they are stored in the local app configuration.

## How it works

ZTLDive combines model planning with local desktop tools. The selected model decides what to do; the Rust application handles supported computer interactions, input, waiting for UI changes and task state.

| Capability | Description |
| --- | --- |
| Voice and text | Give Zential instructions using the microphone or companion app. |
| Desktop interaction | Use supported UI controls, keyboard input, pointer actions and local commands. |
| Live steering | Add instructions while a task is running. |
| Task interruption | Pause a task for a new request, then return to the previous task when possible. |
| Observability | Review the timeline of prompts, actions, results and timings. |
| Local speech recognition | Supported speech models can run locally on your PC. |

The model provider may receive your prompt, relevant screen context and screenshots needed to perform a task. Only use ZTLDive with content you are comfortable sharing with the selected provider.

## Install

### Windows x64

1. Open the [ZTLDive Releases page](https://github.com/Idontlikeurmom/ZTLDive/releases).
2. Download the latest available **ZTLDive-Setup.exe** release asset.
3. Run the installer and follow the setup steps.
4. Open ZTLDive, choose a provider in **Settings → Providers**, and configure your model access.

If no release asset is available yet, build from source using the instructions below.

### macOS and Linux

Platform support and setup requirements depend on the current build. See the repository's platform documentation and release assets for the latest supported packages. You can also build from source where the required platform dependencies are available.

## Build from source

### Requirements

- Rust toolchain
- Windows: Visual Studio C++ build tools and Windows SDK
- macOS: Xcode Command Line Tools
- Linux: system packages described in [docs/linux.md](docs/linux.md)

### Build

From the repository root:

```powershell
cargo build --locked --release --workspace
```

On Windows, launch the built application:

```powershell
.\target\release\buadive.exe
```

Run the workspace tests:

```powershell
cargo test --locked --workspace
```

To package a Windows installer:

```powershell
.\scripts\package.ps1
```

The packaging script may use an internal legacy filename; the published release workflow names the distributable installer **ZTLDive-Setup.exe**.

## Project structure

| Crate | Purpose |
| --- | --- |
| `buadive-core` | Shared types, configuration and trace storage. |
| `buadive-uia` | Desktop UI Automation and control discovery. |
| `buadive-cursor` | Pointer, input, screenshots and visual change detection. |
| `buadive-providers` | Model and provider integrations. |
| `buadive-voice` | Microphone capture and speech recognition. |
| `buadive-agent` | Agent loop, task execution and steering. |
| `buadive-app` | Desktop app, tray, overlay and companion interface. |

The crate and executable identifiers are retained for compatibility with the current source tree; the user-facing product name is **ZTLDive**.

## Documentation

- [Model guide](MODELS.md)
- [Linux setup](docs/linux.md)
- [Dive 5 roadmap](DIVE5.md)
- [Open an issue](https://github.com/Idontlikeurmom/ZTLDive/issues)

## License

See the repository's [LICENSE](LICENSE) file for the applicable license and terms.
