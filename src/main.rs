use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Stdout};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Frame;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Alignment, Constraint, Direction, Flex, Layout, Margin, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Clear, Paragraph, Row, Table, TableState, Wrap};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

const API_URL: &str = "https://models.dev/api.json";
const CACHE_FILE_NAME: &str = "api-cache.json";

#[derive(Clone)]
struct ProviderEntry {
    key: String,
    name: String,
}

#[derive(Clone)]
struct ModelRowData {
    provider_key: String,
    provider_name: String,
    model_key: String,
    model_id: String,
    model_name: String,
}

struct ProviderData {
    name: String,
    raw: Value,
    models: BTreeMap<String, Value>,
}

struct ApiSnapshot {
    providers: BTreeMap<String, ProviderData>,
    provider_entries: Vec<ProviderEntry>,
    rows: Vec<ModelRowData>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SearchMode {
    Provider,
    ModelId,
}

impl SearchMode {
    fn label(self) -> &'static str {
        match self {
            Self::Provider => "Provider",
            Self::ModelId => "Model ID",
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct AppConfig {
    favorite_providers: BTreeSet<String>,
}

enum View {
    Grid,
    Details,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortColumn {
    Provider,
    Model,
    ModelId,
}

impl SortColumn {
    fn label(self) -> &'static str {
        match self {
            Self::Provider => "provider",
            Self::Model => "model",
            Self::ModelId => "model_id",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortDirection {
    Asc,
    Desc,
}

impl SortDirection {
    fn label(self) -> &'static str {
        match self {
            Self::Asc => "asc",
            Self::Desc => "desc",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DataOrigin {
    Live,
    Cache,
}

impl DataOrigin {
    fn label(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Cache => "cache",
        }
    }
}

struct App {
    snapshot: ApiSnapshot,
    config: AppConfig,
    config_path: PathBuf,
    cache_path: PathBuf,
    view: View,
    search_mode: SearchMode,
    sort_column: SortColumn,
    sort_direction: SortDirection,
    search_text: String,
    is_searching: bool,
    favorites_only: bool,
    show_favorites_panel: bool,
    provider_cursor: usize,
    selected_filtered: usize,
    details_scroll: u16,
    filtered_indices: Vec<usize>,
    data_origin: DataOrigin,
    status_message: String,
}

impl App {
    fn new(
        snapshot: ApiSnapshot,
        config: AppConfig,
        config_path: PathBuf,
        cache_path: PathBuf,
        data_origin: DataOrigin,
        status_message: String,
    ) -> Self {
        let mut app = Self {
            snapshot,
            config,
            config_path,
            cache_path,
            view: View::Grid,
            search_mode: SearchMode::Provider,
            sort_column: SortColumn::Provider,
            sort_direction: SortDirection::Asc,
            search_text: String::new(),
            is_searching: false,
            favorites_only: false,
            show_favorites_panel: false,
            provider_cursor: 0,
            selected_filtered: 0,
            details_scroll: 0,
            filtered_indices: Vec::new(),
            data_origin,
            status_message,
        };
        app.rebuild_filter();
        app
    }

    fn selected_row(&self) -> Option<&ModelRowData> {
        let row_index = *self.filtered_indices.get(self.selected_filtered)?;
        self.snapshot.rows.get(row_index)
    }

    fn rebuild_filter(&mut self) {
        let selected_key = self
            .selected_row()
            .map(|row| Self::row_identity(row).to_string());

        let query = self.search_text.to_lowercase();
        let mut indices: Vec<usize> = self
            .snapshot
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                if self.favorites_only
                    && !self.config.favorite_providers.contains(&row.provider_key)
                {
                    return false;
                }

                if query.is_empty() {
                    return true;
                }

                match self.search_mode {
                    SearchMode::Provider => {
                        row.provider_key.to_lowercase().contains(&query)
                            || row.provider_name.to_lowercase().contains(&query)
                    }
                    SearchMode::ModelId => {
                        row.model_id.to_lowercase().contains(&query)
                            || row.model_name.to_lowercase().contains(&query)
                    }
                }
            })
            .map(|(idx, _)| idx)
            .collect();

        indices.sort_by(|left_idx, right_idx| {
            let left = &self.snapshot.rows[*left_idx];
            let right = &self.snapshot.rows[*right_idx];
            self.compare_rows(left, right)
        });

        self.filtered_indices = indices;

        if let Some(selected_key) = selected_key
            && let Some(found) = self.filtered_indices.iter().position(|row_index| {
                self.snapshot
                    .rows
                    .get(*row_index)
                    .is_some_and(|row| Self::row_identity(row) == selected_key)
            })
        {
            self.selected_filtered = found;
            return;
        }

        if self.selected_filtered >= self.filtered_indices.len() {
            self.selected_filtered = self.filtered_indices.len().saturating_sub(1);
        }
    }

    fn compare_rows(&self, left: &ModelRowData, right: &ModelRowData) -> Ordering {
        let ordering = match self.sort_column {
            SortColumn::Provider => left
                .provider_key
                .cmp(&right.provider_key)
                .then(left.model_id.cmp(&right.model_id)),
            SortColumn::Model => left
                .model_name
                .to_lowercase()
                .cmp(&right.model_name.to_lowercase())
                .then(left.model_id.cmp(&right.model_id))
                .then(left.provider_key.cmp(&right.provider_key)),
            SortColumn::ModelId => left
                .model_id
                .to_lowercase()
                .cmp(&right.model_id.to_lowercase())
                .then(left.provider_key.cmp(&right.provider_key)),
        };

        match self.sort_direction {
            SortDirection::Asc => ordering,
            SortDirection::Desc => ordering.reverse(),
        }
    }

    fn row_identity(row: &ModelRowData) -> String {
        format!("{}::{}", row.provider_key, row.model_key)
    }

    fn move_selection_down(&mut self) {
        if self.filtered_indices.is_empty() {
            return;
        }
        if self.selected_filtered + 1 < self.filtered_indices.len() {
            self.selected_filtered += 1;
        }
    }

    fn move_selection_up(&mut self) {
        if self.selected_filtered > 0 {
            self.selected_filtered -= 1;
        }
    }

    fn move_provider_cursor_down(&mut self) {
        if self.provider_cursor + 1 < self.snapshot.provider_entries.len() {
            self.provider_cursor += 1;
        }
    }

    fn move_provider_cursor_up(&mut self) {
        if self.provider_cursor > 0 {
            self.provider_cursor -= 1;
        }
    }

    fn toggle_current_provider_favorite(&mut self) -> Result<()> {
        let Some(provider) = self.snapshot.provider_entries.get(self.provider_cursor) else {
            return Ok(());
        };

        if self.config.favorite_providers.contains(&provider.key) {
            self.config.favorite_providers.remove(&provider.key);
        } else {
            self.config.favorite_providers.insert(provider.key.clone());
        }

        save_config(&self.config_path, &self.config)?;
        self.rebuild_filter();
        Ok(())
    }

    fn set_sort_column(&mut self, column: SortColumn) {
        self.sort_column = column;
        self.rebuild_filter();
    }

    fn toggle_sort_direction(&mut self) {
        self.sort_direction = match self.sort_direction {
            SortDirection::Asc => SortDirection::Desc,
            SortDirection::Desc => SortDirection::Asc,
        };
        self.rebuild_filter();
    }

    fn refresh_data(&mut self) {
        match fetch_live_snapshot(&self.cache_path) {
            Ok(snapshot) => {
                self.snapshot = snapshot;
                self.provider_cursor = self
                    .provider_cursor
                    .min(self.snapshot.provider_entries.len().saturating_sub(1));
                self.data_origin = DataOrigin::Live;
                self.status_message = "Refresh complete (live)".to_string();
                self.rebuild_filter();
            }
            Err(live_error) => {
                if let Ok(snapshot) = load_cached_snapshot(&self.cache_path) {
                    self.snapshot = snapshot;
                    self.provider_cursor = self
                        .provider_cursor
                        .min(self.snapshot.provider_entries.len().saturating_sub(1));
                    self.data_origin = DataOrigin::Cache;
                    self.status_message = format!(
                        "Live refresh failed; showing cache: {}",
                        live_error.root_cause()
                    );
                    self.rebuild_filter();
                } else {
                    self.status_message = format!(
                        "Refresh failed; keeping current data: {}",
                        live_error.root_cause()
                    );
                }
            }
        }
    }

    fn selected_details_json(&self) -> String {
        let Some(row) = self.selected_row() else {
            return "No model selected.".to_string();
        };

        let Some(provider) = self.snapshot.providers.get(&row.provider_key) else {
            return "Provider not found.".to_string();
        };

        let Some(model_raw) = provider.models.get(&row.model_key) else {
            return "Model details not found.".to_string();
        };

        let mut provider_without_models = provider.raw.clone();
        if let Some(object) = provider_without_models.as_object_mut() {
            object.remove("models");
        }

        let mut payload = Map::new();
        payload.insert(
            "provider_key".to_string(),
            Value::String(row.provider_key.clone()),
        );
        payload.insert(
            "provider_name".to_string(),
            Value::String(provider.name.clone()),
        );
        payload.insert("provider".to_string(), provider_without_models);
        payload.insert(
            "model_key".to_string(),
            Value::String(row.model_key.clone()),
        );
        payload.insert("model".to_string(), model_raw.clone());

        serde_json::to_string_pretty(&Value::Object(payload))
            .unwrap_or_else(|_| "Unable to render details payload as formatted JSON.".to_string())
    }
}

fn main() -> Result<()> {
    let config_path = config_file_path()?;
    let cache_path = cache_file_path(&config_path)?;
    let config = load_config(&config_path)?;
    let (snapshot, data_origin, status_message) = load_initial_snapshot(&cache_path)
        .context("Failed to load models.dev data and no cache is available")?;

    let mut terminal = setup_terminal()?;
    let mut app = App::new(
        snapshot,
        config,
        config_path,
        cache_path,
        data_origin,
        status_message,
    );

    let run_result = run_app(&mut terminal, &mut app);
    let restore_result = restore_terminal(&mut terminal);

    if let Err(error) = run_result {
        if let Err(restore_error) = restore_result {
            return Err(error.context(format!(
                "Additionally failed to restore terminal: {restore_error}"
            )));
        }
        return Err(error);
    }

    restore_result?;
    Ok(())
}

fn run_app(terminal: &mut Terminal<CrosstermBackend<Stdout>>, app: &mut App) -> Result<()> {
    loop {
        terminal.draw(|frame| draw_ui(frame, app))?;

        if !event::poll(Duration::from_millis(150))? {
            continue;
        }

        let Event::Key(key) = event::read()? else {
            continue;
        };

        if key.kind != KeyEventKind::Press {
            continue;
        }

        let should_quit = handle_key(app, key)?;
        if should_quit {
            return Ok(());
        }
    }
}

fn handle_key(app: &mut App, key: KeyEvent) -> Result<bool> {
    if app.is_searching {
        match key.code {
            KeyCode::Esc => {
                app.is_searching = false;
            }
            KeyCode::Enter => {
                app.is_searching = false;
                app.rebuild_filter();
            }
            KeyCode::Backspace => {
                app.search_text.pop();
                app.rebuild_filter();
            }
            KeyCode::Char(c) => {
                app.search_text.push(c);
                app.rebuild_filter();
            }
            _ => {}
        }
        return Ok(false);
    }

    match app.view {
        View::Grid => handle_grid_key(app, key),
        View::Details => {
            handle_details_key(app, key);
            Ok(false)
        }
    }
}

fn handle_grid_key(app: &mut App, key: KeyEvent) -> Result<bool> {
    if app.show_favorites_panel {
        match key.code {
            KeyCode::Esc | KeyCode::Char('f') | KeyCode::Char('F') => {
                app.show_favorites_panel = false;
                return Ok(false);
            }
            KeyCode::Down => {
                app.move_provider_cursor_down();
                return Ok(false);
            }
            KeyCode::Up => {
                app.move_provider_cursor_up();
                return Ok(false);
            }
            KeyCode::Char(' ') => {
                app.toggle_current_provider_favorite()?;
                return Ok(false);
            }
            _ => {}
        }
    }

    match key.code {
        KeyCode::Char('q') | KeyCode::Char('Q') => Ok(true),
        KeyCode::Down => {
            app.move_selection_down();
            Ok(false)
        }
        KeyCode::Up => {
            app.move_selection_up();
            Ok(false)
        }
        KeyCode::Enter => {
            if app.selected_row().is_some() {
                app.view = View::Details;
                app.details_scroll = 0;
            }
            Ok(false)
        }
        KeyCode::Esc => {
            app.search_text.clear();
            app.rebuild_filter();
            Ok(false)
        }
        KeyCode::Char('/') => {
            app.is_searching = true;
            Ok(false)
        }
        KeyCode::Char('p') | KeyCode::Char('P') => {
            app.search_mode = SearchMode::Provider;
            app.rebuild_filter();
            Ok(false)
        }
        KeyCode::Char('m') | KeyCode::Char('M') => {
            app.search_mode = SearchMode::ModelId;
            app.rebuild_filter();
            Ok(false)
        }
        KeyCode::Char('f') | KeyCode::Char('F') => {
            app.show_favorites_panel = !app.show_favorites_panel;
            Ok(false)
        }
        KeyCode::Char('o') | KeyCode::Char('O') => {
            app.favorites_only = !app.favorites_only;
            app.rebuild_filter();
            Ok(false)
        }
        KeyCode::Char('r') | KeyCode::Char('R') => {
            app.refresh_data();
            Ok(false)
        }
        KeyCode::Char('1') => {
            app.set_sort_column(SortColumn::Provider);
            Ok(false)
        }
        KeyCode::Char('2') => {
            app.set_sort_column(SortColumn::Model);
            Ok(false)
        }
        KeyCode::Char('3') => {
            app.set_sort_column(SortColumn::ModelId);
            Ok(false)
        }
        KeyCode::Char('s') | KeyCode::Char('S') => {
            app.toggle_sort_direction();
            Ok(false)
        }
        _ => Ok(false),
    }
}

fn handle_details_key(app: &mut App, key: KeyEvent) {
    match key.code {
        KeyCode::Esc | KeyCode::Enter => {
            app.view = View::Grid;
        }
        KeyCode::Down => {
            app.details_scroll = app.details_scroll.saturating_add(1);
        }
        KeyCode::Up => {
            app.details_scroll = app.details_scroll.saturating_sub(1);
        }
        _ => {}
    }
}

fn draw_ui(frame: &mut Frame<'_>, app: &mut App) {
    let root = frame.area();

    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(8),
            Constraint::Length(3),
        ])
        .split(root);

    draw_header(frame, app, vertical[0]);
    draw_grid_section(frame, app, vertical[1]);
    draw_help(frame, app, vertical[2]);

    if app.show_favorites_panel {
        draw_favorites_panel(frame, app);
    }

    if matches!(app.view, View::Details) {
        draw_details_popup(frame, app);
    }
}

fn draw_header(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let status = if app.is_searching { "typing" } else { "idle" };
    let total_rows = app.snapshot.rows.len();
    let filtered_rows = app.filtered_indices.len();
    let favorites = app.config.favorite_providers.len();
    let favorites_only = if app.favorites_only { "on" } else { "off" };

    let content = Line::from(vec![
        Span::styled(
            "models-dev ",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("| "),
        Span::raw(format!(
            "Search({}): /{} [{}]",
            app.search_mode.label(),
            app.search_text,
            status
        )),
        Span::raw(" | "),
        Span::raw(format!("Rows: {filtered_rows}/{total_rows}")),
        Span::raw(" | "),
        Span::raw(format!("Favorites: {favorites} (filter {favorites_only})")),
        Span::raw(" | "),
        Span::raw(format!(
            "Sort: {} {}",
            app.sort_column.label(),
            app.sort_direction.label()
        )),
        Span::raw(" | "),
        Span::raw(format!("Data: {}", app.data_origin.label())),
        Span::raw(" | "),
        Span::raw(app.status_message.clone()),
    ]);

    let block = Paragraph::new(content)
        .block(Block::default().title("Status").borders(Borders::ALL))
        .alignment(Alignment::Left);
    frame.render_widget(block, area);
}

fn draw_grid_section(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let mut state = TableState::default();
    if !app.filtered_indices.is_empty() {
        state.select(Some(app.selected_filtered));
    }

    let rows = app.filtered_indices.iter().map(|row_index| {
        let row = &app.snapshot.rows[*row_index];
        Row::new(vec![
            Cell::from(row.provider_key.clone()),
            Cell::from(row.model_name.clone()),
            Cell::from(format!("{}/{}", row.provider_key, row.model_id)),
        ])
    });

    let table = Table::new(
        rows,
        [
            Constraint::Length(24),
            Constraint::Percentage(42),
            Constraint::Percentage(34),
        ],
    )
    .header(
        Row::new(vec!["Provider", "Model", "Model ID"]).style(
            Style::default()
                .add_modifier(Modifier::BOLD)
                .fg(Color::Yellow),
        ),
    )
    .row_highlight_style(
        Style::default()
            .bg(Color::Rgb(26, 39, 57))
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    )
    .column_spacing(1)
    .block(
        Block::default()
            .title("Models Grid (Enter for details)")
            .borders(Borders::ALL),
    );

    frame.render_stateful_widget(table, area, &mut state);
}

fn draw_help(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let details_help = if matches!(app.view, View::Details) {
        "Details: Up/Down scroll, Esc close"
    } else {
        "Grid: Up/Down move, Enter details"
    };

    let help_text = format!(
        "{details_help} | / search | P provider | M model id | 1/2/3 sort col | S sort dir | R refresh | F favorites panel | O favorites-only | Space toggle favorite (panel) | Q quit"
    );

    let widget = Paragraph::new(help_text)
        .wrap(Wrap { trim: true })
        .block(Block::default().title("Keys").borders(Borders::ALL));
    frame.render_widget(widget, area);
}

fn draw_favorites_panel(frame: &mut Frame<'_>, app: &App) {
    let area = centered_rect(65, 72, frame.area());
    frame.render_widget(Clear, area);

    let lines: Vec<Line<'_>> = app
        .snapshot
        .provider_entries
        .iter()
        .enumerate()
        .map(|(index, provider)| {
            let selected = index == app.provider_cursor;
            let checked = if app.config.favorite_providers.contains(&provider.key) {
                "[x]"
            } else {
                "[ ]"
            };

            let line = format!("{checked} {} ({})", provider.key, provider.name);
            if selected {
                Line::from(Span::styled(
                    line,
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::Green)
                        .add_modifier(Modifier::BOLD),
                ))
            } else {
                Line::from(Span::raw(line))
            }
        })
        .collect();

    let list = Paragraph::new(lines)
        .scroll((app.provider_cursor as u16, 0))
        .wrap(Wrap { trim: true })
        .block(
            Block::default()
                .title("Favorite Providers (Up/Down, Space toggle, F/Esc close)")
                .borders(Borders::ALL),
        );

    frame.render_widget(list, area);
}

fn draw_details_popup(frame: &mut Frame<'_>, app: &App) {
    let area = centered_rect(88, 86, frame.area());
    frame.render_widget(Clear, area);

    let details = app.selected_details_json();
    let content = Paragraph::new(details)
        .scroll((app.details_scroll, 0))
        .wrap(Wrap { trim: false })
        .block(
            Block::default()
                .title("Model Details")
                .borders(Borders::ALL),
        );

    frame.render_widget(content, area);
}

fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let popup_layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100_u16.saturating_sub(percent_y)) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100_u16.saturating_sub(percent_y)) / 2),
        ])
        .split(area);

    let horizontal = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100_u16.saturating_sub(percent_x)) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100_u16.saturating_sub(percent_x)) / 2),
        ])
        .flex(Flex::Center)
        .split(popup_layout[1]);

    horizontal[1].inner(Margin {
        vertical: 0,
        horizontal: 0,
    })
}

fn load_initial_snapshot(cache_path: &Path) -> Result<(ApiSnapshot, DataOrigin, String)> {
    match fetch_live_snapshot(cache_path) {
        Ok(snapshot) => Ok((
            snapshot,
            DataOrigin::Live,
            "Loaded live models.dev data".to_string(),
        )),
        Err(live_error) => {
            let snapshot = load_cached_snapshot(cache_path).with_context(|| {
                format!(
                    "Live fetch failed ({}) and cache is unavailable",
                    live_error.root_cause()
                )
            })?;
            Ok((
                snapshot,
                DataOrigin::Cache,
                format!("Using cache (live failed: {})", live_error.root_cause()),
            ))
        }
    }
}

fn fetch_live_snapshot(cache_path: &Path) -> Result<ApiSnapshot> {
    let raw = fetch_live_json()?;
    save_cache_json(cache_path, &raw)?;
    parse_snapshot(&raw)
}

fn load_cached_snapshot(cache_path: &Path) -> Result<ApiSnapshot> {
    let data = fs::read_to_string(cache_path)
        .with_context(|| format!("Unable to read cache file {}", cache_path.display()))?;
    let raw: Value = serde_json::from_str(&data)
        .with_context(|| format!("Invalid JSON in cache file {}", cache_path.display()))?;
    parse_snapshot(&raw)
}

fn fetch_live_json() -> Result<Value> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(25))
        .build()
        .context("Failed building HTTP client")?;

    client
        .get(API_URL)
        .send()
        .context("Request to models.dev failed")?
        .error_for_status()
        .context("models.dev returned non-success status")?
        .json()
        .context("Failed to parse JSON response")
}

fn parse_snapshot(raw: &Value) -> Result<ApiSnapshot> {
    let mut providers = BTreeMap::new();
    let mut provider_entries = Vec::new();
    let mut rows = Vec::new();

    let root = raw
        .as_object()
        .context("models.dev JSON root is not an object")?;

    for (provider_key, provider_value) in root {
        let Some(provider_object) = provider_value.as_object() else {
            continue;
        };

        let provider_name = provider_object
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(provider_key)
            .to_string();

        let mut models_map = BTreeMap::new();
        if let Some(models) = provider_object.get("models").and_then(Value::as_object) {
            for (model_key, model_value) in models {
                let Some(model_object) = model_value.as_object() else {
                    continue;
                };

                let model_id = model_object
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or(model_key)
                    .to_string();
                let model_name = model_object
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(&model_id)
                    .to_string();

                rows.push(ModelRowData {
                    provider_key: provider_key.to_string(),
                    provider_name: provider_name.clone(),
                    model_key: model_key.to_string(),
                    model_id,
                    model_name,
                });

                models_map.insert(model_key.to_string(), model_value.clone());
            }
        }

        provider_entries.push(ProviderEntry {
            key: provider_key.to_string(),
            name: provider_name.clone(),
        });

        providers.insert(
            provider_key.to_string(),
            ProviderData {
                name: provider_name,
                raw: provider_value.clone(),
                models: models_map,
            },
        );
    }

    provider_entries.sort_by(|left, right| left.key.cmp(&right.key));

    Ok(ApiSnapshot {
        providers,
        provider_entries,
        rows,
    })
}

fn save_cache_json(cache_path: &Path, data: &Value) -> Result<()> {
    let Some(parent) = cache_path.parent() else {
        return Ok(());
    };

    fs::create_dir_all(parent)
        .with_context(|| format!("Unable to create cache directory {}", parent.display()))?;
    let payload = serde_json::to_vec_pretty(data).context("Unable to serialize cache JSON")?;
    fs::write(cache_path, payload)
        .with_context(|| format!("Unable to write cache file {}", cache_path.display()))?;
    Ok(())
}

fn config_file_path() -> Result<PathBuf> {
    if let Ok(xdg_config) = std::env::var("XDG_CONFIG_HOME") {
        let base = PathBuf::from(xdg_config);
        return Ok(base.join("models-dev").join("config.toml"));
    }

    let home = dirs::home_dir().context("Unable to determine home directory")?;
    Ok(home.join(".config").join("models-dev").join("config.toml"))
}

fn cache_file_path(config_path: &Path) -> Result<PathBuf> {
    let parent = config_path.parent().with_context(|| {
        format!(
            "Config path {} does not have a parent directory",
            config_path.display()
        )
    })?;
    Ok(parent.join(CACHE_FILE_NAME))
}

fn load_config(path: &Path) -> Result<AppConfig> {
    let Some(parent) = path.parent() else {
        return Ok(AppConfig::default());
    };

    if !parent.exists() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Unable to create config directory {}", parent.display()))?;
    }

    if !path.exists() {
        let config = AppConfig::default();
        save_config(path, &config)?;
        return Ok(config);
    }

    let data = fs::read_to_string(path)
        .with_context(|| format!("Unable to read config file {}", path.display()))?;
    let config = toml::from_str::<AppConfig>(&data)
        .with_context(|| format!("Invalid config format in {}", path.display()))?;

    Ok(config)
}

fn save_config(path: &Path, config: &AppConfig) -> Result<()> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };

    fs::create_dir_all(parent)
        .with_context(|| format!("Unable to create config directory {}", parent.display()))?;

    let serialized = toml::to_string_pretty(config).context("Unable to serialize config")?;
    fs::write(path, serialized)
        .with_context(|| format!("Unable to write config file {}", path.display()))?;
    Ok(())
}

fn setup_terminal() -> Result<Terminal<CrosstermBackend<Stdout>>> {
    enable_raw_mode().context("Unable to enable raw mode")?;

    let mut stdout = io::stdout();
    execute!(&mut stdout, EnterAlternateScreen).context("Unable to enter alternate screen")?;

    let backend = CrosstermBackend::new(stdout);
    Terminal::new(backend).context("Unable to build terminal backend")
}

fn restore_terminal(terminal: &mut Terminal<CrosstermBackend<Stdout>>) -> Result<()> {
    disable_raw_mode().context("Unable to disable raw mode")?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)
        .context("Unable to leave alternate screen")?;
    terminal.show_cursor().context("Unable to show cursor")
}
