# models-dev

Terminal UI for browsing `https://models.dev/api.json`.

It fetches provider/model metadata and renders a searchable, keyboard-first grid.

The grid "Model ID" column is shown as `provider/model_id`.

## Requirements

- Rust 1.93.0 (managed by Mise)
- Cargo

## Setup

```bash
mise install
mise use -g rust@1.93.0
```

## Run

```bash
mise run run
```

## Lint / Test

```bash
mise run lint
mise run test
```

## Key Bindings

- `Up` / `Down`: move selected row in the grid
- `Enter`: open selected row details
- `Esc`: close details; in grid, clear current search
- `/`: start typing a search query
- `P`: search by provider key/name
- `M`: search by model ID/name
- `1`: sort by provider
- `2`: sort by model name
- `3`: sort by model ID
- `S`: toggle sort direction (asc/desc)
- `R`: refresh API data live
- `F`: open/close favorite providers panel
- `Space` (in favorites panel): toggle favorite on highlighted provider
- `O`: toggle favorites-only filtering
- `Q`: quit

## Config

The app writes favorites to:

- `$XDG_CONFIG_HOME/models-dev/config.toml` if `XDG_CONFIG_HOME` is set
- Otherwise `~/.config/models-dev/config.toml`

Example:

```toml
favorite_providers = [
  "openai",
  "anthropic",
  "google"
]
```

## Offline Cache

- Successful live fetches are cached in the same config directory at `api-cache.json`.
- If startup cannot reach models.dev, the app automatically falls back to this cache.
