#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, RichText, ScrollArea, Sense,
    Stroke, StrokeKind, Vec2,
};
use serde_json::json;

mod backup;
mod config;
mod i18n;
mod icons;
mod kit;
mod public_nodes;
mod service;
mod settings;
mod theme;
mod updater;
use theme::*;

const VERSION: &str = concat!("v", env!("EASYTIER_APP_VERSION"));

pub(crate) fn app_icon() -> (u32, u32, Vec<u8>) {
    static ICON: &[u8] = include_bytes!("../assets/icon.png");
    let mut reader = png::Decoder::new(std::io::Cursor::new(ICON))
        .read_info()
        .expect("read icon png");
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).expect("decode icon png");
    buf.truncate(info.buffer_size());
    if info.color_type == png::ColorType::Rgba {
        (info.width, info.height, buf)
    } else {
        let mut rgba = Vec::with_capacity((info.width * info.height * 4) as usize);
        for px in buf.chunks_exact(3) {
            rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
        }
        (info.width, info.height, rgba)
    }
}

#[cfg(windows)]
mod gate;
#[cfg(windows)]
mod tray;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Status,
    Traffic,
    Peers,
    Routes,
    Config,
    Logs,
    Settings,
}

const NETWORK_TABS: [Tab; 6] = [
    Tab::Status,
    Tab::Traffic,
    Tab::Peers,
    Tab::Routes,
    Tab::Config,
    Tab::Logs,
];

fn tab_label(tab: Tab) -> &'static str {
    match tab {
        Tab::Status => i18n::t("状态", "Status"),
        Tab::Traffic => i18n::t("流量", "Traffic"),
        Tab::Peers => i18n::t("成员", "Peers"),
        Tab::Routes => i18n::t("路由", "Routes"),
        Tab::Config => i18n::t("配置", "Config"),
        Tab::Logs => i18n::t("日志", "Logs"),
        Tab::Settings => i18n::t("设置", "Settings"),
    }
}

fn tab_icon(tab: Tab) -> icons::Icon {
    match tab {
        Tab::Status => icons::Icon::Activity,
        Tab::Traffic => icons::Icon::Chart,
        Tab::Peers => icons::Icon::Users,
        Tab::Routes => icons::Icon::Route,
        Tab::Config => icons::Icon::Sliders,
        Tab::Logs => icons::Icon::Terminal,
        Tab::Settings => icons::Icon::Gear,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UpdatePhase {
    Idle,
    Checking,
    Downloading,
    Ready,
}

enum UpdateMsg {
    Checked(Result<Option<updater::Offer>, String>),
    Progress(u64, u64),
    Downloaded(Result<updater::StagedUpdate, String>),
}

enum BackupMsg {
    BackedUp {
        auto_triggered: bool,
        result: Result<backup::BackupRunResult, String>,
    },
    Restored {
        channel: backup::Channel,
        replace: bool,
        then_backup: bool,
        result: Result<(backup::VaultPayload, backup::VaultEnvelope), String>,
    },
    DeviceCode(Result<backup::DeviceCodeInfo, String>),
    DeviceToken(Result<(String, String), String>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LogFilter {
    All,
    Info,
    Warn,
    Error,
}

impl LogFilter {
    fn label(self) -> &'static str {
        match self {
            LogFilter::All => "ALL",
            LogFilter::Info => "INFO",
            LogFilter::Warn => "WARN",
            LogFilter::Error => "ERROR",
        }
    }

    fn color(self) -> Color32 {
        match self {
            LogFilter::All => TEXT(),
            LogFilter::Info => RX(),
            LogFilter::Warn => WARN(),
            LogFilter::Error => ERR(),
        }
    }

    fn matches(self, level: &str) -> bool {
        match self {
            LogFilter::All => true,
            LogFilter::Info => level == "INFO",
            LogFilter::Warn => level == "WARN",
            LogFilter::Error => level == "ERROR",
        }
    }
}

/// One timestamped log record. Continuation lines (multi-line anyhow/panic
/// dumps, raw TOML dumps, pretty-printed debug values) have no timestamp of
/// their own and belong to the record above them; the record carries one
/// time and one level so filtering and copying keep whole segments.
#[derive(Clone, PartialEq, Eq)]
struct LogEntry {
    time: String,
    level: String,
    lines: Vec<String>,
}

/// Selectable member-table columns. The old client let users choose which
/// peer fields to show (NAT type, node id, relay, ...); the data comes from
/// the core's `peer` JSON, so the columns are just a display choice.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PeerCol {
    Hostname,
    Ipv4,
    Cidr,
    Cost,
    Proto,
    Latency,
    Loss,
    Tx,
    Rx,
    Nat,
    Version,
    NodeId,
    Relay,
    Routes,
}

impl PeerCol {
    const ALL: [PeerCol; 14] = [
        PeerCol::Hostname,
        PeerCol::Ipv4,
        PeerCol::Cidr,
        PeerCol::Cost,
        PeerCol::Proto,
        PeerCol::Latency,
        PeerCol::Loss,
        PeerCol::Tx,
        PeerCol::Rx,
        PeerCol::Nat,
        PeerCol::Version,
        PeerCol::NodeId,
        PeerCol::Relay,
        PeerCol::Routes,
    ];

    fn label(self) -> &'static str {
        match self {
            PeerCol::Hostname => i18n::t("成员", "Member"),
            PeerCol::Ipv4 => i18n::t("虚拟 IPv4", "Virtual IPv4"),
            PeerCol::Cidr => i18n::t("网段", "Subnet"),
            PeerCol::Cost => i18n::t("连接", "Route"),
            PeerCol::Proto => i18n::t("隧道", "Tunnel"),
            PeerCol::Latency => i18n::t("延迟", "Latency"),
            PeerCol::Loss => i18n::t("丢包", "Loss"),
            PeerCol::Tx => i18n::t("上传", "Upload"),
            PeerCol::Rx => i18n::t("下载", "Download"),
            PeerCol::Nat => i18n::t("NAT 类型", "NAT Type"),
            PeerCol::Version => i18n::t("版本", "Version"),
            PeerCol::NodeId => i18n::t("节点 ID", "Node ID"),
            PeerCol::Relay => i18n::t("中继", "Relay"),
            PeerCol::Routes => i18n::t("子网路由", "Subnets"),
        }
    }

    /// Stable key for settings.json; must not change between releases.
    fn key(self) -> &'static str {
        match self {
            PeerCol::Hostname => "hostname",
            PeerCol::Ipv4 => "ipv4",
            PeerCol::Cidr => "cidr",
            PeerCol::Cost => "cost",
            PeerCol::Proto => "proto",
            PeerCol::Latency => "latency",
            PeerCol::Loss => "loss",
            PeerCol::Tx => "tx",
            PeerCol::Rx => "rx",
            PeerCol::Nat => "nat",
            PeerCol::Version => "version",
            PeerCol::NodeId => "nodeid",
            PeerCol::Relay => "relay",
            PeerCol::Routes => "routes",
        }
    }

    /// Relative column width; the hostname slot holds an avatar plus two lines.
    /// NAT and version hold long values, so they get the widest slots after
    /// the hostname; low-information columns are kept narrow.
    fn weight(self) -> f32 {
        match self {
            PeerCol::Hostname => 2.0,
            PeerCol::Nat => 1.7,
            PeerCol::Version => 1.6,
            PeerCol::Ipv4 => 1.25,
            PeerCol::Cidr => 1.15,
            PeerCol::NodeId | PeerCol::Relay | PeerCol::Routes => 1.3,
            PeerCol::Proto | PeerCol::Latency => 0.95,
            PeerCol::Cost => 0.9,
            PeerCol::Loss => 0.8,
            _ => 1.0,
        }
    }

    /// Slot width below which the column's typical value gets clipped. When
    /// the columns cannot all fit, these widths are kept and the table scrolls
    /// horizontally instead of squeezing text.
    fn min_width(self) -> f32 {
        match self {
            PeerCol::Hostname => 168.0,
            PeerCol::Ipv4 => 112.0,
            PeerCol::Cidr => 118.0,
            PeerCol::Cost => 64.0,
            PeerCol::Proto => 84.0,
            PeerCol::Latency => 72.0,
            PeerCol::Loss => 64.0,
            PeerCol::Tx | PeerCol::Rx => 92.0,
            PeerCol::Nat => 118.0,
            PeerCol::Version => 100.0,
            PeerCol::NodeId => 112.0,
            PeerCol::Relay => 96.0,
            PeerCol::Routes => 140.0,
        }
    }

    fn default_on(self) -> bool {
        matches!(
            self,
            PeerCol::Hostname
                | PeerCol::Ipv4
                | PeerCol::Cost
                | PeerCol::Proto
                | PeerCol::Latency
                | PeerCol::Loss
                | PeerCol::Tx
                | PeerCol::Rx
                | PeerCol::Nat
                | PeerCol::Version
        )
    }
}

fn default_peer_cols() -> Vec<PeerCol> {
    PeerCol::ALL
        .into_iter()
        .filter(|c| c.default_on())
        .collect()
}

fn load_peer_cols() -> Vec<PeerCol> {
    let keys = settings::read_peer_cols().unwrap_or_default();
    let mut cols: Vec<PeerCol> = PeerCol::ALL
        .into_iter()
        .filter(|c| keys.iter().any(|k| k == c.key()))
        .collect();
    if cols.is_empty() {
        cols = default_peer_cols();
    }
    cols
}

const LOG_CAP: usize = 2000;
/// Width of the time + level columns, reused to indent continuation lines.
const LOG_INDENT: &str = "                  ";

fn classify_log_head(line: &str) -> Option<(String, String, String)> {
    // The core pads the level to five columns ("...Z  INFO"), so split on
    // whitespace boundaries instead of single separators.
    let line = line.trim_start();
    let stamp_end = line.find(char::is_whitespace)?;
    let stamp = &line[..stamp_end];
    let after_stamp = line[stamp_end..].trim_start();
    let level_end = after_stamp.find(char::is_whitespace)?;
    let level = &after_stamp[..level_end];
    let rest = after_stamp[level_end..].trim_start();
    if stamp.len() < 19
        || !stamp.contains(['T', '-'])
        || level.is_empty()
        || !level.chars().all(|c| c.is_ascii_uppercase())
    {
        return None;
    }
    let time = local_hms(stamp).unwrap_or_else(|| stamp.get(11..19).unwrap_or(stamp).to_owned());
    let mut level = level.to_owned();
    if level == "INFO" && looks_like_error(rest) {
        level = "ERROR".to_owned();
    }
    let level = if level == "TRACE" {
        "DEBUG".to_owned()
    } else {
        level
    };
    Some((time, level, rest.to_owned()))
}

fn guess_level(text: &str) -> String {
    if looks_like_error(text) {
        "ERROR".to_owned()
    } else if text.to_lowercase().contains("warn") {
        "WARN".to_owned()
    } else {
        String::new()
    }
}

fn classify_logs(lines: &[String]) -> Vec<LogEntry> {
    let mut out: Vec<LogEntry> = Vec::new();
    for raw in lines {
        let line = raw.trim_end();
        match classify_log_head(line) {
            Some((time, level, text)) => out.push(LogEntry {
                time,
                level,
                lines: vec![text],
            }),
            None => {
                let text = line.trim_start().to_owned();
                match out.last_mut() {
                    // Continuations stay part of the previous record even when
                    // they start at column 0 (e.g. the closing ")" of a dump).
                    Some(last) => last.lines.push(text),
                    // The tail can start mid-record after truncation; keep the
                    // orphan lines visible as their own segment.
                    None => {
                        let level = guess_level(line);
                        out.push(LogEntry {
                            time: String::new(),
                            level,
                            lines: vec![text],
                        });
                    }
                }
            }
        }
    }
    out
}

fn local_hms(stamp: &str) -> Option<String> {
    let body = stamp.trim_end_matches('Z');
    let naive = chrono::NaiveDateTime::parse_from_str(body, "%Y-%m-%dT%H:%M:%S%.f").ok()?;
    let utc = chrono::DateTime::<chrono::Utc>::from_naive_utc_and_offset(naive, chrono::Utc);
    Some(
        utc.with_timezone(&chrono::Local)
            .format("%H:%M:%S")
            .to_string(),
    )
}

fn start_public_fetch(picker: &mut PublicPicker) {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(public_nodes::fetch());
    });
    picker.rx = Some(rx);
}

fn glass_window_frame() -> egui::Frame {
    egui::Frame::window(&egui::Style::default())
        .fill(modal_fill())
        .stroke(Stroke::new(1.0, tint(28)))
        .corner_radius(CornerRadius::same(RADIUS_LG))
        .inner_margin(egui::Margin::same(GAP_LG as i8))
}

fn modal_scrim(ctx: &egui::Context, id: &str) {
    egui::Area::new(egui::Id::new(id))
        .order(egui::Order::Middle)
        .fixed_pos(Pos2::ZERO)
        .show(ctx, |ui| {
            let rect = ctx.content_rect();
            ui.painter()
                .rect_filled(rect, 0.0, Color32::from_black_alpha(110));
            ui.allocate_rect(rect, Sense::click());
        });
}

fn modal_header(ui: &mut egui::Ui, title: &str, subtitle: &str, close: &mut bool) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(RichText::new(title).size(FONT_LG).strong().color(TEXT()));
            if !subtitle.is_empty() {
                ui.label(RichText::new(subtitle).size(FONT_SM).color(DIM()));
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            if kit::icon_button(ui, icons::Icon::Close, "关闭", true).clicked() {
                *close = true;
            }
        });
    });
    ui.add_space(GAP_SM);
}

fn glass_section(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(tint(6))
        .stroke(Stroke::new(1.0, tint(14)))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).size(FONT_SM).color(DIM()));
            ui.add_space(5.0);
            add(ui);
        });
    ui.add_space(8.0);
}

fn field_label(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(FONT_SM).color(MUTED()));
}

fn text_input(ui: &mut egui::Ui, value: &mut String, hint: &str, password: bool) {
    let mut edit = egui::TextEdit::singleline(value)
        .frame(egui::Frame::NONE)
        .hint_text(hint);
    if password {
        edit = edit.password(true);
    }
    egui::Frame::new()
        .fill(INPUT())
        .stroke(Stroke::new(1.0, BORDER()))
        .corner_radius(CornerRadius::same(RADIUS))
        .inner_margin(egui::Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add_sized([ui.available_width(), 22.0], edit);
        });
}

fn method_card(ui: &mut egui::Ui, selected: bool, title: &str, desc: &str) -> bool {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 52.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let p = ui.painter();
    p.rect_filled(
        rect,
        CornerRadius::same(RADIUS_LG),
        if selected {
            theme::selection_fill()
        } else if resp.hovered() {
            tint(9)
        } else {
            tint(5)
        },
    );
    p.rect_stroke(
        rect,
        CornerRadius::same(RADIUS_LG),
        Stroke::new(
            1.0,
            if selected {
                ACCENT()
            } else if resp.hovered() {
                HOVER_STROKE()
            } else {
                BORDER()
            },
        ),
        StrokeKind::Inside,
    );
    p.text(
        Pos2::new(rect.left() + GAP, rect.top() + 9.0),
        Align2::LEFT_TOP,
        title,
        FontId::proportional(FONT_BASE),
        if selected { TEXT() } else { MUTED() },
    );
    p.text(
        Pos2::new(rect.left() + GAP, rect.top() + 28.0),
        Align2::LEFT_TOP,
        desc,
        FontId::proportional(FONT_SM),
        DIM(),
    );
    resp.clicked()
}

fn public_node_title(node: &public_nodes::PublicNode) -> String {
    let mut title = node.name.clone();
    while let Some(scheme_idx) = title.find("://") {
        let start = title[..scheme_idx]
            .char_indices()
            .rev()
            .take_while(|(_, c)| c.is_ascii_alphanumeric() || matches!(*c, '_' | '+' | '-'))
            .last()
            .map(|(i, _)| i)
            .unwrap_or(scheme_idx);
        let end = title[scheme_idx..]
            .char_indices()
            .find(|(_, c)| c.is_whitespace() || "（(【[，,）)】]".contains(*c))
            .map(|(i, _)| scheme_idx + i)
            .unwrap_or(title.len());
        title.replace_range(start..end, "");
    }
    strip_marker_groups(&mut title);
    let cleaned = title
        .trim_matches(|c: char| c.is_whitespace() || "（）()【】[]·-/|:：".contains(c))
        .trim();
    let host = node
        .address
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(node.address.as_str());
    if cleaned.is_empty() || cleaned == node.description.trim() {
        host.to_owned()
    } else {
        cleaned.to_owned()
    }
}

fn strip_marker_groups(s: &mut String) {
    for (open, close) in [('[', ']'), ('【', '】')] {
        let mut from = 0;
        while let Some(rel) = s[from..].find(open) {
            let start = from + rel;
            let Some(end_rel) = s[start..].find(close) else {
                break;
            };
            let end = start + end_rel + close.len_utf8();
            let inner = &s[start + open.len_utf8()..start + end_rel];
            let short_cjk = inner.chars().count() <= 4
                && inner.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
            if short_cjk {
                s.replace_range(start..end, "");
                from = start;
            } else {
                from = end;
            }
        }
    }
}

fn group_header(ui: &mut egui::Ui, label: &str, count: usize, accent: Color32) {
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(6.0, 6.0), Sense::hover());
        ui.painter().circle_filled(rect.center(), 3.0, accent);
        ui.label(RichText::new(label).size(FONT_SM).strong().color(MUTED()));
        ui.label(RichText::new(count.to_string()).size(FONT_XS).color(DIM()));
    });
    ui.add_space(4.0);
}

fn public_node_card(
    ui: &mut egui::Ui,
    node: &public_nodes::PublicNode,
    existing: &[String],
    add: &mut Option<String>,
) {
    let already = existing.iter().any(|u| u == &node.address);
    let resp = egui::Frame::new()
        .fill(tint(7))
        .stroke(Stroke::new(1.0, tint(16)))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::symmetric(13, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let row_w = ui.available_width();
            ui.allocate_ui_with_layout(
                Vec2::new(row_w, 22.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    let (dot, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                    ui.painter()
                        .circle_filled(dot.center(), 3.5, if node.online { OK() } else { DIM() });
                    ui.allocate_ui_with_layout(
                        Vec2::new((ui.available_width() - 74.0).max(80.0), 22.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(public_node_title(node))
                                        .size(FONT_BODY)
                                        .color(if node.online { TEXT() } else { MUTED() }),
                                )
                                .truncate(),
                            );
                        },
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if already {
                            kit::chip(ui, "已添加", DIM(), tint(8));
                        } else if kit::button(
                            ui,
                            kit::Btn::new("添加")
                                .kind(kit::BtnKind::Primary)
                                .icon(icons::Icon::Plus)
                                .width(64.0)
                                .height(22.0),
                        )
                        .clicked()
                        {
                            *add = Some(node.address.clone());
                        }
                    });
                },
            );
            ui.add_space(3.0);
            let row_w = ui.available_width();
            ui.allocate_ui_with_layout(
                Vec2::new(row_w, 20.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new((ui.available_width() - 300.0).max(80.0), 20.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&node.address)
                                        .monospace()
                                        .size(FONT_XS)
                                        .color(MUTED()),
                                )
                                .truncate(),
                            );
                        },
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(p) = node.uptime_pct {
                            let color = if p >= 99.0 {
                                OK()
                            } else if p >= 95.0 {
                                WARN()
                            } else {
                                ERR()
                            };
                            kit::chip(
                                ui,
                                &format!("{p:.1}% / 24h"),
                                color,
                                tint(7),
                            );
                        }
                        match node.local_ping {
                            Some(ms) if ms >= 2 => {
                                let color = if ms < 80 {
                                    RX()
                                } else if ms < 200 {
                                    WARN()
                                } else {
                                    ERR()
                                };
                                kit::chip(ui, &format!("{ms} ms"), color, tint(7));
                            }
                            _ => kit::chip(ui, "延迟 —", DIM(), tint(7)),
                        }
                        if node.masked {
                            kit::chip(ui, "掩码地址", DIM(), tint(7));
                        }
                        if node.can_relay {
                            kit::chip(ui, "可中转", MUTED(), tint(7));
                        } else {
                            kit::chip(ui, "禁中转", WARN(), tint(7));
                        }
                        if !node.online {
                            kit::chip(ui, "离线", ERR(), tint(7));
                        }
                        if node.official {
                            kit::chip(ui, "官方", ACCENT(), tint(10));
                        }
                    });
                },
            );
            if !node.description.is_empty() {
                ui.add_space(2.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(&node.description)
                            .size(FONT_XS)
                            .color(DIM()),
                    )
                    .truncate(),
                );
            }
        });
    resp.response.on_hover_ui(|ui| {
        ui.set_max_width(420.0);
        ui.label(RichText::new(public_node_title(node)).strong());
        ui.label(
            RichText::new(&node.address)
                .monospace()
                .size(FONT_SM)
                .color(MUTED()),
        );
        ui.label(RichText::new(&node.name).size(FONT_XS).color(DIM()));
        if !node.description.is_empty() {
            ui.label(RichText::new(&node.description).size(FONT_SM).color(TEXT()));
        }
        ui.label(
            RichText::new(format!(
                "状态：{} · 中转：{} · 来源：{}",
                if node.online { "在线" } else { "离线" },
                if node.can_relay { "支持" } else { "不支持" },
                if node.official { "官方" } else { "社区" }
            ))
            .size(FONT_XS)
            .color(DIM()),
        );
    });
    ui.add_space(5.0);
}

fn is_public_peer(p: &service::Peer) -> bool {
    let h = p.hostname.to_lowercase();
    h.starts_with("publicserver") || h.starts_with("public_") || h.contains("公共节点")
}

fn looks_like_error(text: &str) -> bool {
    let lower = text.to_lowercase();
    lower.contains("error") || lower.contains("fail") || lower.contains("panic") || text.contains("TunnelError")
}

fn is_valid_machine_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn validate_config_server(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Web 配置服务端地址不能为空（例如 udp://host:22020/admin 或用户名）".to_owned());
    }
    if trimmed.len() > 256 || trimmed.starts_with('-') {
        return Err("Web 配置服务端地址格式无效".to_owned());
    }
    let ok = trimmed.bytes().all(|b| {
        b.is_ascii_graphic()
            && !matches!(
                b,
                b'"' | b'\'' | b'`' | b'$' | b';' | b'|' | b'&' | b'<' | b'>' | b'\\'
            )
    });
    if !ok {
        return Err("Web 配置服务端地址包含非法字符或空格".to_owned());
    }
    Ok(trimmed.to_owned())
}

struct NewDialog {
    name: String,
    secret: String,
    method: u8,
    dhcp: bool,
    web_managed: bool,
    config_server: String,
}

struct PublicPicker {
    rx: Option<Receiver<Result<Vec<public_nodes::PublicNode>, String>>>,
    nodes: Vec<public_nodes::PublicNode>,
    error: Option<String>,
    query: String,
}

enum RemoteMsg {
    Loaded(Result<service::RemoteConfigEdit, String>),
    Saved(Result<(service::RemoteConfigEdit, service::RemoteSaveMode), String>),
}

struct RemoteDialog {
    host: String,
    port_text: String,
    candidate_ports: Vec<u16>,
    loading: bool,
    saving: bool,
    tab: usize,
    persist_remote: bool,
    error: Option<String>,
    saved_msg: Option<String>,
    orig: Option<service::RemoteConfigEdit>,
    edit: Option<service::RemoteConfigEdit>,
    rx: Option<std::sync::mpsc::Receiver<RemoteMsg>>,
}

struct App {
    tab: Tab,
    search: String,
    peer_query: String,
    show_public_peers: bool,
    peer_cols: Vec<PeerCol>,
    show_peer_cols: bool,
    peer_scroll_x: f32,
    config: config::NetworkConfig,
    config_dirty: bool,
    config_source: String,
    config_loaded_id: String,
    config_conflict_notified: String,
    config_error: Option<String>,
    show_advanced: bool,
    peer_urls_open: bool,
    secret_visible: bool,
    instance_name: String,
    rpc_port_text: String,
    auto_start: bool,
    remote_manage: bool,
    whitelist_text: String,
    console_level: String,
    web_managed: bool,
    config_server_text: String,
    machine_id_text: String,
    new_dialog: Option<NewDialog>,
    public_picker: Option<PublicPicker>,
    remote_dialog: Option<RemoteDialog>,
    remote_port_cache: std::collections::HashMap<String, u16>,
    confirm_delete: Option<(String, String)>,
    pending_active: Option<String>,
    peers: Vec<service::Peer>,
    selected_peer: Option<usize>,
    history: VecDeque<(f32, f32)>,
    node: Option<service::NodeInfo>,
    routes: Vec<service::Route>,
    route_query: String,
    kernel: Option<service::KernelProgress>,
    kernel_proxy: String,
    custom_proxy: String,
    selected_version: String,
    releases: Option<settings::ReleaseInfo>,
    releases_error: Option<String>,
    releases_loading: bool,
    proxies: Vec<settings::LocalProxy>,
    proxies_scanned: bool,
    autostart: Option<settings::Autostart>,
    autostart_min: bool,
    status_error: Option<String>,
    instances: Vec<service::Instance>,
    active: Option<String>,
    service_running: bool,
    service_error: Option<String>,
    session_rx: f64,
    session_tx: f64,
    last_counters: Option<(f64, f64, Instant)>,
    traffic_store: std::collections::HashMap<String, settings::TrafficSnapshot>,
    traffic_resume: Option<(f64, f64)>,
    traffic_saved_at: Instant,
    prev_running: bool,
    logs: Vec<LogEntry>,
    log_filter: LogFilter,
    toast: Option<(String, f64, bool)>,
    busy: Option<&'static str>,
    font_loaded: bool,
    icon_tex: egui::TextureHandle,
    style_dark: egui::Style,
    style_light: egui::Style,
    light: bool,
    theme_mode: theme::Mode,
    lang: i18n::Lang,
    toml_open: bool,
    toml_editor: String,
    toml_error: Option<String>,
    toml_extra: toml_edit::DocumentMut,
    quitting: bool,
    confirm_close: bool,
    update_offer: Option<updater::Offer>,
    update_phase: UpdatePhase,
    update_progress: (u64, u64),
    update_file: Option<updater::StagedUpdate>,
    update_error: Option<String>,
    update_dialog: bool,
    update_manual: bool,
    update_skipped: Option<String>,
    next_update_check: Instant,
    update_rx: Option<Receiver<UpdateMsg>>,
    backup_cfg: backup::BackupConfig,
    backup_busy: bool,
    backup_show_secrets: bool,
    backup_status: Option<(String, bool)>,
    backup_rx: Option<Receiver<BackupMsg>>,
    backup_restore_replace: bool,
    backup_channel_tab: usize,
    backup_gist_advanced: bool,
    backup_device_code: Option<backup::DeviceCodeInfo>,
    backup_device_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    backup_device_rx: Option<Receiver<BackupMsg>>,
    backup_conflict: Option<backup::RemoteMeta>,
    auto_backup_due: Option<Instant>,
    actions: Sender<service::Action>,
    events: Receiver<service::Event>,
    #[cfg(windows)]
    gate: gate::UiGate,
}

fn zero_history() -> VecDeque<(f32, f32)> {
    (0..30).map(|_| (0.0, 0.0)).collect()
}

fn empty_toml_extra() -> toml_edit::DocumentMut {
    String::new().parse().expect("empty TOML document")
}

fn network_cidr(ip: &str, len: u8) -> Option<String> {
    let parts: Vec<u8> = ip
        .trim()
        .split('.')
        .map(|part| part.parse::<u8>().ok())
        .collect::<Option<_>>()?;
    if parts.len() != 4 || !(1..=32).contains(&len) {
        return None;
    }
    let value = u32::from_be_bytes([parts[0], parts[1], parts[2], parts[3]]);
    let mask = u32::MAX << (32 - len);
    let [a, b, c, d] = (value & mask).to_be_bytes();
    Some(format!("{a}.{b}.{c}.{d}/{len}"))
}

fn apply_toml_draft(
    text: &str,
    instance_id: &str,
    cfg: &mut config::NetworkConfig,
) -> Result<toml_edit::DocumentMut, String> {
    let mut parsed = config::decode_toml(text)?;
    parsed.instance_id = instance_id.to_owned();
    parsed.networking_method = cfg.networking_method;
    let extra = config::extras_from_toml(text)?;
    *cfg = parsed;
    Ok(extra)
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, #[cfg(windows)] gate: gate::UiGate) -> Self {
        let (font_loaded, style_dark, style_light) = theme::setup(&cc.egui_ctx);
        let theme_mode = settings::read_theme_mode()
            .map(|value| theme::Mode::parse(&value))
            .unwrap_or(theme::Mode::System);
        let light = theme::apply(&cc.egui_ctx, theme_mode, &style_dark, &style_light);
        let lang = i18n::Lang::parse(&settings::read_language());
        i18n::set(lang);
        let (icon_w, icon_h, icon_rgba) = app_icon();
        let icon_tex = cc.egui_ctx.load_texture(
            "app-icon",
            egui::ColorImage::from_rgba_unmultiplied(
                [icon_w as usize, icon_h as usize],
                &icon_rgba,
            ),
            egui::TextureOptions::LINEAR,
        );
        let (actions, events) = service::spawn(cc.egui_ctx.clone());
        let mut app = Self {
            tab: Tab::Status,
            search: String::new(),
            peer_query: String::new(),
            show_public_peers: false,
            peer_cols: load_peer_cols(),
            show_peer_cols: false,
            peer_scroll_x: 0.0,
            config: config::NetworkConfig::default(),
            config_dirty: false,
            config_source: String::new(),
            config_loaded_id: String::new(),
            config_conflict_notified: String::new(),
            config_error: None,
            show_advanced: false,
            peer_urls_open: false,
            secret_visible: false,
            instance_name: String::new(),
            rpc_port_text: String::new(),
            auto_start: false,
            remote_manage: false,
            whitelist_text: String::new(),
            console_level: String::new(),
            web_managed: false,
            config_server_text: String::new(),
            machine_id_text: String::new(),
            new_dialog: None,
            public_picker: None,
            remote_dialog: None,
            remote_port_cache: std::collections::HashMap::new(),
            confirm_delete: None,
            pending_active: None,
            peers: Vec::new(),
            selected_peer: None,
            history: zero_history(),
            node: None,
            routes: Vec::new(),
            route_query: String::new(),
            kernel: None,
            kernel_proxy: "direct".to_owned(),
            custom_proxy: String::new(),
            selected_version: String::new(),
            releases: None,
            releases_error: None,
            releases_loading: false,
            proxies: Vec::new(),
            proxies_scanned: false,
            autostart: None,
            autostart_min: true,
            status_error: None,
            instances: Vec::new(),
            active: settings::read_active_id(),
            service_running: false,
            service_error: None,
            session_rx: 0.0,
            session_tx: 0.0,
            last_counters: None,
            traffic_store: settings::read_traffic(),
            traffic_resume: None,
            traffic_saved_at: Instant::now(),
            prev_running: false,
            logs: Vec::new(),
            log_filter: LogFilter::All,
            toast: None,
            busy: None,
            font_loaded,
            icon_tex,
            style_dark,
            style_light,
            light,
            theme_mode,
            lang,
            toml_open: false,
            toml_editor: String::new(),
            toml_error: None,
            toml_extra: empty_toml_extra(),
            quitting: false,
            confirm_close: false,
            update_offer: None,
            update_phase: UpdatePhase::Idle,
            update_progress: (0, 0),
            update_file: None,
            update_error: None,
            update_dialog: false,
            update_manual: false,
            update_skipped: settings::read_skip_version(),
            next_update_check: Instant::now() + Duration::from_secs(5),
            update_rx: None,
            backup_cfg: backup::load_config(),
            backup_busy: false,
            backup_show_secrets: false,
            backup_status: None,
            backup_rx: None,
            backup_restore_replace: false,
            backup_channel_tab: 0,
            backup_gist_advanced: false,
            backup_device_code: None,
            backup_device_cancel: None,
            backup_device_rx: None,
            backup_conflict: None,
            auto_backup_due: None,
            actions,
            events,
            #[cfg(windows)]
            gate,
        };
        let _ = app.actions.send(service::Action::AutostartGet);
        if let Some(id) = app.active.clone() {
            let _ = app.actions.send(service::Action::SetActive(id.clone()));
            app.restore_traffic(&id);
        }
        app
    }

    fn active_instance(&self) -> Option<&service::Instance> {
        let id = self.active.as_deref()?;
        self.instances.iter().find(|i| i.id == id)
    }

    fn active_name(&self) -> String {
        self.active_instance()
            .map(|i| i.name.clone())
            .unwrap_or_else(|| "未选择网络".to_owned())
    }

    fn active_running(&self) -> bool {
        self.active_instance().map(|i| i.running()).unwrap_or(false)
    }

    fn set_active(&mut self, id: String) {
        if self.active.as_deref() == Some(id.as_str()) {
            return;
        }
        if self.active.is_some() && !self.traffic_store.is_empty() {
            settings::write_traffic(&self.traffic_store);
        }
        self.active = Some(id.clone());
        settings::write_active_id(&id);
        let _ = self.actions.send(service::Action::SetActive(id.clone()));
        self.peers.clear();
        self.node = None;
        self.routes.clear();
        self.route_query.clear();
        self.status_error = None;
        self.selected_peer = None;
        self.history = zero_history();
        self.session_rx = 0.0;
        self.session_tx = 0.0;
        self.last_counters = None;
        self.traffic_resume = None;
        self.restore_traffic(&id);
        self.prev_running = false;
        self.logs.clear();
        self.config_dirty = false;
        self.config_source.clear();
        self.instance_name.clear();
        self.rpc_port_text.clear();
        self.auto_start = false;
        self.remote_manage = false;
        self.whitelist_text.clear();
        self.console_level.clear();
        self.web_managed = false;
        self.config_server_text.clear();
        self.machine_id_text.clear();
        self.config_error = None;
        self.toml_editor.clear();
        self.toml_error = None;
        self.toml_extra = empty_toml_extra();
    }

    fn apply_theme(&mut self, ctx: &egui::Context) {
        self.light = theme::apply(ctx, self.theme_mode, &self.style_dark, &self.style_light);
    }

    fn ensure_config(&mut self) -> Option<(String, bool)> {
        let Some(inst) = self.active_instance().cloned() else {
            return None;
        };
        let web_mode = inst.is_web_managed();
        let source_key = if web_mode {
            format!(
                "web:{}|{}",
                inst.config_server.as_deref().unwrap_or(""),
                inst.machine_id.as_deref().unwrap_or("")
            )
        } else {
            inst.config_toml.clone()
        };
        if (!web_mode && inst.config_toml.is_empty()) || source_key == self.config_source {
            return None;
        }
        let same_instance = !self.config_loaded_id.is_empty() && self.config_loaded_id == inst.id;
        if self.config_dirty {
            if same_instance && self.config_conflict_notified != source_key {
                self.config_conflict_notified = source_key;
                return Some((
                    i18n::t(
                        "远端配置已变更，当前保留本机未保存修改",
                        "Remote config changed; keeping your unsaved local edits",
                    )
                    .to_owned(),
                    false,
                ));
            }
            return None;
        }
        let external_update = same_instance && !self.config_source.is_empty();
        if web_mode {
            self.toml_extra = empty_toml_extra();
            self.toml_editor.clear();
            self.toml_error = None;
            self.config_error = None;
            self.config = config::NetworkConfig {
                instance_id: inst.id.clone(),
                ..Default::default()
            };
        } else {
            self.toml_extra = config::extras_from_toml(&inst.config_toml)
                .unwrap_or_else(|_| empty_toml_extra());
            self.toml_editor = inst.config_toml.clone();
            self.toml_error = None;
            match config::decode_toml(&inst.config_toml) {
                Ok(mut cfg) => {
                    cfg.instance_id = inst.id.clone();
                    self.config = cfg;
                    self.config_error = None;
                }
                Err(e) => {
                    self.toml_error = Some(e.clone());
                    self.config_error = Some(e);
                    self.config = config::NetworkConfig {
                        instance_id: inst.id.clone(),
                        ..Default::default()
                    };
                }
            }
        }
        self.instance_name = inst.name.clone();
        self.rpc_port_text = inst.rpc_port.to_string();
        self.auto_start = inst.auto_start;
        self.remote_manage = inst.remote_manage;
        self.whitelist_text = inst.whitelist.join(", ");
        self.console_level = inst.console_log_level.clone().unwrap_or_default();
        self.web_managed = web_mode;
        self.config_server_text = inst.config_server.clone().unwrap_or_default();
        self.machine_id_text = inst.machine_id.clone().unwrap_or_default();
        self.config_source = source_key;
        self.config_loaded_id = inst.id;
        self.config_conflict_notified.clear();
        if external_update {
            Some((
                i18n::t(
                    "检测到远端配置更新，已自动同步到本机配置页",
                    "Remote config change detected and synced to Config tab",
                )
                .to_owned(),
                true,
            ))
        } else {
            None
        }
    }

    fn update_traffic(&mut self) {
        let rx_total: f64 = self.peers.iter().map(|p| p.rx).sum();
        let tx_total: f64 = self.peers.iter().map(|p| p.tx).sum();
        let now = Instant::now();
        if self.last_counters.is_none() && self.traffic_resume.is_none() {
            // First sample of this session: peer counters are cumulative for
            // the current core session, so they already cover the traffic
            // that happened before this UI started.
            self.session_rx = rx_total;
            self.session_tx = tx_total;
        } else if let Some((last_rx, last_tx)) = self.traffic_resume.take() {
            if rx_total + tx_total >= last_rx + last_tx {
                self.session_rx += (rx_total - last_rx).max(0.0);
                self.session_tx += (tx_total - last_tx).max(0.0);
            } else {
                // The core restarted while no UI was watching, so the
                // counters describe a fresh session.
                self.session_rx = rx_total;
                self.session_tx = tx_total;
            }
        } else if let Some((prev_rx, prev_tx, at)) = self.last_counters {
            let dt = now.duration_since(at).as_secs_f64().max(0.05);
            let drx = (rx_total - prev_rx).max(0.0);
            let dtx = (tx_total - prev_tx).max(0.0);
            self.session_rx += drx;
            self.session_tx += dtx;
            let rx_speed = (drx / dt / (1024.0 * 1024.0)) as f32;
            let tx_speed = (dtx / dt / (1024.0 * 1024.0)) as f32;
            self.history.push_back((rx_speed, tx_speed));
            while self.history.len() > 30 {
                self.history.pop_front();
            }
        }
        self.last_counters = Some((rx_total, tx_total, now));

        if let Some(id) = self.active.clone() {
            if self.active_running() {
                self.traffic_store.insert(
                    id,
                    settings::TrafficSnapshot {
                        rx: self.session_rx,
                        tx: self.session_tx,
                        last_rx: rx_total,
                        last_tx: tx_total,
                        history: self.history.iter().copied().collect(),
                    },
                );
            }
            if self.traffic_saved_at.elapsed() >= Duration::from_secs(5) {
                self.traffic_saved_at = Instant::now();
                settings::write_traffic(&self.traffic_store);
            }
        }
    }

    fn reset_session(&mut self) {
        self.session_rx = 0.0;
        self.session_tx = 0.0;
        self.last_counters = None;
        self.traffic_resume = None;
        self.history = zero_history();
        if let Some(id) = self.active.clone() {
            if self.traffic_store.remove(&id).is_some() {
                settings::write_traffic(&self.traffic_store);
            }
        }
    }

    fn restore_traffic(&mut self, id: &str) {
        if let Some(snap) = self.traffic_store.get(id).cloned() {
            self.session_rx = snap.rx;
            self.session_tx = snap.tx;
            self.traffic_resume = Some((snap.last_rx, snap.last_tx));
            if !snap.history.is_empty() {
                let mut h = VecDeque::with_capacity(30);
                let skip = snap.history.len().saturating_sub(30);
                let tail = &snap.history[skip..];
                for _ in tail.len()..30 {
                    h.push_back((0.0, 0.0));
                }
                for &pt in tail {
                    h.push_back(pt);
                }
                self.history = h;
            }
        }
    }

    fn toast(&mut self, ctx: &egui::Context, message: impl Into<String>, ok: bool) {
        self.toast = Some((message.into(), ctx.input(|i| i.time), ok));
    }

    fn rpc_port(&self) -> Option<u16> {
        self.rpc_port_text
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
    }

    fn validate_all(&self) -> Result<(), String> {
        if self.web_managed {
            validate_config_server(&self.config_server_text)?;
            let mid = self.machine_id_text.trim();
            if !mid.is_empty() && !is_valid_machine_id(mid) {
                return Err("设备标识（Machine ID）仅支持字母、数字、- 和 _，且不超过 64 字符".to_owned());
            }
            if let Some(active_id) = self.active.as_deref() {
                let effective_mid = if mid.is_empty() { active_id } else { mid };
                let dup = self.instances.iter().any(|i| {
                    i.id != active_id
                        && i.is_web_managed()
                        && i.machine_id
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(&i.id)
                            == effective_mid
                });
                if dup {
                    return Err("设备标识（Machine ID）与其他 Web 托管实例重复，请更换唯一标识".to_owned());
                }
            }
        } else {
            if let Some(err) = &self.toml_error {
                return Err(format!("TOML 源码有误：{err}"));
            }
            if let Some(err) = &self.config_error {
                return Err(format!("TOML 解析失败：{err}"));
            }
            config::validate(&self.config)?;
        }
        if self.rpc_port().is_none() {
            return Err("RPC 端口必须在 1-65535 之间".to_owned());
        }
        if self.instance_name.trim().is_empty() {
            return Err("实例名称不能为空".to_owned());
        }
        if self.remote_manage {
            let whitelist = config::parse_whitelist(&self.whitelist_text);
            if whitelist.is_empty() {
                return Err(
                    "开启远程管理必须填写 RPC 白名单（填 EasyTier 虚拟网段，如 10.126.126.0/24）"
                        .to_owned(),
                );
            }
            config::validate_cidrs(&whitelist)?;
        }
        Ok(())
    }

    fn effective_name(&self) -> String {
        let name = self.instance_name.trim();
        if name.is_empty() {
            self.config.network_name.trim().to_owned()
        } else {
            name.to_owned()
        }
    }

    fn build_payload(
        &self,
        inst: &service::Instance,
        toml_text: String,
        desired: &str,
    ) -> serde_json::Value {
        let config_server = if self.web_managed {
            let s = self.config_server_text.trim();
            if s.is_empty() {
                serde_json::Value::Null
            } else {
                serde_json::Value::String(s.to_owned())
            }
        } else {
            serde_json::Value::Null
        };
        let machine_id = {
            let m = self.machine_id_text.trim();
            if self.web_managed && !m.is_empty() {
                serde_json::Value::String(m.to_owned())
            } else {
                serde_json::Value::Null
            }
        };
        json!({
            "instance_id": inst.id,
            "name": self.effective_name(),
            "config_toml": toml_text,
            "rpc_port": self.rpc_port().unwrap_or(inst.rpc_port),
            "auto_start": self.auto_start,
            "desired_state": desired,
            "remote_manage_enabled": self.remote_manage,
            "rpc_whitelist_cidrs": config::parse_whitelist(&self.whitelist_text),
            "console_log_level": if self.console_level.is_empty() {
                serde_json::Value::Null
            } else {
                serde_json::Value::String(self.console_level.clone())
            },
            "config_server": config_server,
            "machine_id": machine_id,
        })
    }

    fn serialize_config(&self, inst: &service::Instance) -> Result<String, String> {
        if self.web_managed {
            return Ok(String::new());
        }
        if self.config_dirty || self.config_source.is_empty() || self.config_source.starts_with("web:") {
            let mut cfg = self.config.clone();
            cfg.instance_id = inst.id.clone();
            Ok(config::encode_with_extras(&cfg, &self.toml_extra, true))
        } else {
            Ok(inst.config_toml.clone())
        }
    }

    fn mark_saved(&mut self, toml_text: &str) {
        self.config_dirty = false;
        let server_opt = if self.web_managed {
            let s = self.config_server_text.trim();
            (!s.is_empty()).then(|| s.to_owned())
        } else {
            None
        };
        let mid_opt = if self.web_managed {
            let m = self.machine_id_text.trim();
            (!m.is_empty()).then(|| m.to_owned())
        } else {
            None
        };
        self.config_source = if self.web_managed {
            format!(
                "web:{}|{}",
                server_opt.as_deref().unwrap_or(""),
                mid_opt.as_deref().unwrap_or("")
            )
        } else {
            toml_text.to_owned()
        };
        self.toml_editor = toml_text.to_owned();
        self.toml_error = None;
        let Some(id) = self.active.clone() else {
            return;
        };
        let name = self.effective_name();
        let rpc_port = self.rpc_port().unwrap_or(0);
        let whitelist = config::parse_whitelist(&self.whitelist_text);
        let level = if self.console_level.is_empty() {
            None
        } else {
            Some(self.console_level.clone())
        };
        if let Some(inst) = self.instances.iter_mut().find(|i| i.id == id) {
            inst.config_toml = toml_text.to_owned();
            inst.name = name;
            if rpc_port > 0 {
                inst.rpc_port = rpc_port;
            }
            inst.auto_start = self.auto_start;
            inst.remote_manage = self.remote_manage;
            inst.whitelist = whitelist;
            inst.console_log_level = level;
            inst.config_server = server_opt;
            inst.machine_id = mid_opt;
        }
    }

    fn toggle_running(&mut self, ctx: &egui::Context) {
        if self.busy.is_some() {
            return;
        }
        self.ensure_config();
        let Some(inst) = self.active_instance().cloned() else {
            self.toast(ctx, "没有可操作的网络实例", false);
            return;
        };
        let start = !inst.running();
        if start {
            if let Err(e) = self.validate_all() {
                self.toast(ctx, format!("请先修正配置：{e}"), false);
                self.tab = Tab::Config;
                return;
            }
        }
        let toml_text = match self.serialize_config(&inst) {
            Ok(text) => text,
            Err(e) => {
                self.toast(ctx, e, false);
                return;
            }
        };
        let payload = self.build_payload(
            &inst,
            toml_text.clone(),
            if start { "running" } else { "stopped" },
        );
        self.mark_saved(&toml_text);
        self.busy = Some(if start { "启动中…" } else { "停止中…" });
        let _ = self.actions.send(service::Action::SetRunning {
            id: inst.id,
            start,
            payload: Some(payload),
        });
    }

    fn restart_network(&mut self, ctx: &egui::Context) {
        if self.busy.is_some() {
            return;
        }
        self.ensure_config();
        let Some(inst) = self.active_instance().cloned() else {
            self.toast(ctx, "没有可操作的网络实例", false);
            return;
        };
        if !inst.running() {
            self.toggle_running(ctx);
            return;
        }
        if let Err(e) = self.validate_all() {
            self.toast(ctx, format!("请先修正配置：{e}"), false);
            self.tab = Tab::Config;
            return;
        }
        let toml_text = match self.serialize_config(&inst) {
            Ok(text) => text,
            Err(e) => {
                self.toast(ctx, e, false);
                return;
            }
        };
        let payload = self.build_payload(&inst, toml_text.clone(), "running");
        self.mark_saved(&toml_text);
        self.busy = Some("重启中…");
        let _ = self.actions.send(service::Action::Restart {
            id: inst.id,
            payload,
        });
    }

    fn save_config(&mut self, ctx: &egui::Context) {
        if self.busy.is_some() {
            return;
        }
        self.ensure_config();
        let Some(inst) = self.active_instance().cloned() else {
            self.toast(ctx, "没有可保存的实例", false);
            return;
        };
        if let Err(e) = self.validate_all() {
            self.toast(ctx, e, false);
            return;
        }
        let toml_text = match self.serialize_config(&inst) {
            Ok(text) => text,
            Err(e) => {
                self.toast(ctx, e, false);
                return;
            }
        };
        let desired = if inst.running() { "running" } else { "stopped" };
        let payload = self.build_payload(&inst, toml_text.clone(), desired);
        self.busy = Some("保存中…");
        self.mark_saved(&toml_text);
        let _ = self.actions.send(service::Action::Sync {
            payload,
            label: "保存配置".to_owned(),
        });
    }

    fn reset_config(&mut self, ctx: &egui::Context) {
        if self.active_instance().is_none() {
            return;
        }
        self.config_source.clear();
        self.config_dirty = false;
        self.ensure_config();
        self.toast(ctx, "已恢复为服务端保存的配置", true);
    }

    fn merge_logs(&mut self, incoming: Vec<LogEntry>) {
        if incoming.is_empty() {
            return;
        }
        if self.logs.is_empty() {
            self.logs = incoming;
        } else {
            // The last buffered record may still be growing (the file tail can
            // end mid-record), so match records by their head line and take
            // the fresher copy from the incoming batch.
            let same_head = |a: &LogEntry, b: &LogEntry| {
                a.time == b.time && a.level == b.level && a.lines.first() == b.lines.first()
            };
            let last = self.logs.last().expect("logs is not empty");
            if let Some(pos) = incoming.iter().rposition(|entry| entry == last) {
                self.logs.extend_from_slice(&incoming[pos + 1..]);
            } else if let Some(pos) = incoming.iter().rposition(|entry| same_head(last, entry)) {
                // The buffered copy was captured while the record was still
                // being written; keep the fresher, longer one.
                self.logs.pop();
                self.logs.extend_from_slice(&incoming[pos..]);
            } else {
                self.logs.extend_from_slice(&incoming);
            }
        }
        if self.logs.len() > LOG_CAP {
            let drop = self.logs.len() - LOG_CAP;
            self.logs.drain(..drop);
        }
    }

    fn import_toml_from_clipboard(&mut self, ctx: &egui::Context) {
        let text = match read_clipboard_text() {
            Ok(text) => text,
            Err(err) => {
                self.toast(ctx, format!("读取剪贴板失败：{err}"), false);
                return;
            }
        };
        if text.trim().is_empty() {
            self.toast(ctx, "剪贴板为空，没有可导入的 TOML", false);
            return;
        }
        self.import_toml_text(ctx, &text);
    }

    fn import_toml_text(&mut self, ctx: &egui::Context, text: &str) {
        let Some(inst) = self.active_instance().cloned() else {
            self.toast(ctx, "没有可导入配置的实例", false);
            return;
        };
        let mut imported = match config::decode_toml(text) {
            Ok(cfg) => cfg,
            Err(err) => {
                self.toast(ctx, err, false);
                return;
            }
        };
        imported.instance_id = inst.id.clone();
        if !imported.peer_urls.is_empty() {
            imported.networking_method = 1;
        }
        if let Err(err) = config::validate(&imported) {
            self.toast(ctx, format!("导入失败：{err}"), false);
            return;
        }
        self.toml_extra = config::extras_from_toml(text).unwrap_or_else(|_| empty_toml_extra());
        self.config = imported;
        self.toml_editor = config::encode_with_extras(&self.config, &self.toml_extra, true);
        self.toml_error = None;
        self.config_error = None;
        self.config_dirty = true;
        self.secret_visible = false;
        self.peer_urls_open = self.config.networking_method != 2 && !self.config.peer_urls.is_empty();
        self.toast(ctx, "已从剪贴板导入 TOML，保存配置后生效", true);
    }

    fn open_new_dialog(&mut self) {
        self.new_dialog = Some(NewDialog {
            name: "新网络".to_owned(),
            secret: String::new(),
            method: 2,
            dhcp: true,
            web_managed: false,
            config_server: String::new(),
        });
    }

    fn open_public_picker(&mut self) {
        let mut picker = PublicPicker {
            rx: None,
            nodes: Vec::new(),
            error: None,
            query: String::new(),
        };
        start_public_fetch(&mut picker);
        self.public_picker = Some(picker);
    }

    fn refresh_public_picker(&mut self) {
        if let Some(picker) = self.public_picker.as_mut() {
            picker.error = None;
            start_public_fetch(picker);
        }
    }

    fn next_rpc_port(&self) -> Option<u16> {
        let used: Vec<u16> = self.instances.iter().map(|i| i.rpc_port).collect();
        for port in 15888u16..16888 {
            if used.contains(&port) {
                continue;
            }
            if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
                return Some(port);
            }
        }
        None
    }

    fn create_instance(&mut self, ctx: &egui::Context) {
        let Some(dlg) = self.new_dialog.take() else {
            return;
        };
        let name = dlg.name.trim().to_owned();
        if name.is_empty() {
            self.toast(ctx, "实例名称不能为空", false);
            self.new_dialog = Some(dlg);
            return;
        }
        let Some(rpc_port) = self.next_rpc_port() else {
            self.toast(ctx, "没有可用的 RPC 端口（15888-16887）", false);
            self.new_dialog = Some(dlg);
            return;
        };
        let id = uuid::Uuid::new_v4().to_string();
        let (toml_text, config_server, machine_id) = if dlg.web_managed {
            let server = match validate_config_server(&dlg.config_server) {
                Ok(s) => s,
                Err(e) => {
                    self.toast(ctx, e, false);
                    self.new_dialog = Some(dlg);
                    return;
                }
            };
            (
                String::new(),
                serde_json::Value::String(server),
                serde_json::Value::String(id.clone()),
            )
        } else {
            let mut cfg = config::NetworkConfig::default();
            cfg.instance_id = id.clone();
            cfg.network_name = name.clone();
            cfg.network_secret = dlg.secret;
            cfg.networking_method = dlg.method;
            cfg.dhcp = dlg.dhcp;
            cfg.listener_urls = if self.instances.is_empty() {
                vec![
                    "tcp://0.0.0.0:11010".to_owned(),
                    "udp://0.0.0.0:11010".to_owned(),
                    "wg://0.0.0.0:11011".to_owned(),
                ]
            } else {
                vec![
                    "tcp://0.0.0.0:0".to_owned(),
                    "udp://0.0.0.0:0".to_owned(),
                    "wg://0.0.0.0:0".to_owned(),
                ]
            };
            (
                config::encode_toml(&cfg, true),
                serde_json::Value::Null,
                serde_json::Value::Null,
            )
        };
        let payload = json!({
            "instance_id": id.clone(),
            "name": name,
            "config_toml": toml_text,
            "rpc_port": rpc_port,
            "auto_start": false,
            "desired_state": "stopped",
            "remote_manage_enabled": false,
            "rpc_whitelist_cidrs": [],
            "console_log_level": serde_json::Value::Null,
            "config_server": config_server,
            "machine_id": machine_id,
        });
        self.busy = Some("新建中…");
        self.pending_active = Some(id);
        let _ = self.actions.send(service::Action::Create { payload });
    }

    fn clone_instance(&mut self, ctx: &egui::Context) {
        let Some(inst) = self.active_instance().cloned() else {
            self.toast(ctx, "没有可克隆的网络实例", false);
            return;
        };
        let Some(rpc_port) = self.next_rpc_port() else {
            self.toast(ctx, "没有可用的 RPC 端口（15888-16887）", false);
            return;
        };
        let id = uuid::Uuid::new_v4().to_string();
        let name = format!("{} 副本", inst.name);
        let (toml_text, config_server, machine_id) = if inst.is_web_managed() {
            (
                String::new(),
                inst.config_server
                    .clone()
                    .map(serde_json::Value::String)
                    .unwrap_or(serde_json::Value::Null),
                serde_json::Value::String(id.clone()),
            )
        } else {
            let mut cfg = match config::decode_toml(&inst.config_toml) {
                Ok(cfg) => cfg,
                Err(e) => {
                    self.toast(ctx, format!("克隆失败：{e}"), false);
                    return;
                }
            };
            cfg.instance_id = id.clone();
            cfg.listener_urls = vec![
                "tcp://0.0.0.0:0".to_owned(),
                "udp://0.0.0.0:0".to_owned(),
                "wg://0.0.0.0:0".to_owned(),
            ];
            (
                config::encode_toml(&cfg, true),
                serde_json::Value::Null,
                serde_json::Value::Null,
            )
        };
        let payload = json!({
            "instance_id": id.clone(),
            "name": name,
            "config_toml": toml_text,
            "rpc_port": rpc_port,
            "auto_start": false,
            "desired_state": "stopped",
            "remote_manage_enabled": false,
            "rpc_whitelist_cidrs": [],
            "console_log_level": serde_json::Value::Null,
            "config_server": config_server,
            "machine_id": machine_id,
        });
        self.busy = Some("克隆中…");
        self.pending_active = Some(id);
        let _ = self.actions.send(service::Action::Create { payload });
    }

    fn confirm_remove(&mut self) {
        let Some(inst) = self.active_instance().cloned() else {
            return;
        };
        self.confirm_delete = Some((inst.id, inst.name));
    }

    fn delete_instance(&mut self, _ctx: &egui::Context) {
        let Some((id, _name)) = self.confirm_delete.take() else {
            return;
        };
        // Prefer selecting the next network in the list (or previous if deleting
        // the last item) rather than jumping back to the first item.
        if let Some(idx) = self.instances.iter().position(|i| i.id == id) {
            let next_id = self
                .instances
                .get(idx + 1)
                .or_else(|| idx.checked_sub(1).and_then(|prev| self.instances.get(prev)))
                .map(|i| i.id.clone());
            self.pending_active = next_id;
        }
        self.busy = Some("删除中…");
        let _ = self.actions.send(service::Action::Remove { id });
    }

    fn open_remote_dialog(&mut self, ctx: &egui::Context, host: String) {
        let clean_host = host.trim().to_owned();
        let mut ports: Vec<u16> = Vec::new();
        if let Some(&cached) = self.remote_port_cache.get(&clean_host) {
            if cached > 0 {
                ports.push(cached);
            }
        }
        // Standard remote EasyTier RPC port 15888 should be preferred before
        // guessing our own local multi-instance port (e.g. 15892).
        if !ports.contains(&15888) {
            ports.push(15888);
        }
        if let Some(inst) = self.active_instance() {
            if inst.rpc_port > 0 && !ports.contains(&inst.rpc_port) {
                ports.push(inst.rpc_port);
            }
        }
        for inst in &self.instances {
            if inst.rpc_port > 0 && !ports.contains(&inst.rpc_port) {
                ports.push(inst.rpc_port);
            }
        }
        let default_port = ports.first().copied().unwrap_or(15888);
        let auto_load = !clean_host.is_empty();
        self.remote_dialog = Some(RemoteDialog {
            host: clean_host,
            port_text: default_port.to_string(),
            candidate_ports: ports,
            loading: false,
            saving: false,
            tab: 0,
            persist_remote: true,
            error: None,
            saved_msg: None,
            orig: None,
            edit: None,
            rx: None,
        });
        if auto_load {
            self.start_remote_load(ctx, true);
        }
    }

    fn start_remote_load(&mut self, ctx: &egui::Context, auto_scan: bool) {
        let Some(dlg) = self.remote_dialog.as_mut() else {
            return;
        };
        let host = dlg.host.trim().to_owned();
        if host.is_empty() {
            dlg.error = Some(i18n::t("请输入目标设备的虚拟 IP 地址", "Please enter target virtual IP").to_owned());
            return;
        }
        let parsed_port = dlg.port_text.trim().parse::<u16>().ok().filter(|&p| p > 0);
        let scan_default_range = auto_scan || parsed_port.is_none();
        let mut ports = Vec::new();
        if let Some(p) = parsed_port {
            ports.push(p);
        }
        if scan_default_range {
            if let Some(&cached) = self.remote_port_cache.get(&host) {
                if cached > 0 && !ports.contains(&cached) {
                    ports.push(cached);
                }
            }
            for &p in &dlg.candidate_ports {
                if !ports.contains(&p) {
                    ports.push(p);
                }
            }
        }
        let (tx, rx) = std::sync::mpsc::channel();
        dlg.loading = true;
        dlg.saving = false;
        dlg.error = None;
        dlg.saved_msg = None;
        dlg.rx = Some(rx);
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            let res = service::remote_config_load(&host, &ports, scan_default_range);
            let _ = tx.send(RemoteMsg::Loaded(res));
            repaint.request_repaint();
        });
    }

    fn start_remote_save(&mut self, ctx: &egui::Context) {
        let Some(dlg) = self.remote_dialog.as_mut() else {
            return;
        };
        let (Some(orig), Some(edit)) = (dlg.orig.clone(), dlg.edit.clone()) else {
            return;
        };
        let host = dlg.host.trim().to_owned();
        let persist_remote = dlg.persist_remote;
        let (tx, rx) = std::sync::mpsc::channel();
        dlg.saving = true;
        dlg.error = None;
        dlg.saved_msg = None;
        dlg.rx = Some(rx);
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            let res = service::remote_config_patch(&host, &orig, &edit, persist_remote)
                .map(|mode| (edit, mode));
            let _ = tx.send(RemoteMsg::Saved(res));
            repaint.request_repaint();
        });
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        if self.new_dialog.is_some() {
            let mut create = false;
            let mut cancel = ctx.input(|i| i.key_pressed(egui::Key::Escape));
            {
                let dlg = self.new_dialog.as_mut().expect("checked");
                modal_scrim(ctx, "scrim-new-instance");
                egui::Window::new("##new-instance-dialog")
                    .title_bar(false)
                    .collapsible(false)
                    .resizable(false)
                    .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                    .order(egui::Order::Foreground)
                    .frame(glass_window_frame())
                    .show(ctx, |ui| {
                        ui.set_width(430.0);
                        modal_header(
                            ui,
                            "新建网络实例",
                            if dlg.web_managed {
                                "连接 EasyTier Web 控制台下发配置 · 创建后不会自动启动"
                            } else {
                                "写入本地配置 · 创建后不会自动启动"
                            },
                            &mut cancel,
                        );
                        glass_section(ui, "配置来源", |ui| {
                            let mode_idx = if dlg.web_managed { 1 } else { 0 };
                            if let Some(picked) = kit::segmented(
                                ui,
                                "new-dlg-source-mode",
                                &["本地配置", "Web 服务端托管"],
                                mode_idx,
                            ) {
                                dlg.web_managed = picked == 1;
                            }
                        });
                        glass_section(ui, "基本信息", |ui| {
                            field_label(ui, "实例名称");
                            text_input(ui, &mut dlg.name, "例如：home-net", false);
                            ui.add_space(8.0);
                            if dlg.web_managed {
                                field_label(ui, "Web 配置服务端地址");
                                text_input(
                                    ui,
                                    &mut dlg.config_server,
                                    "例如：udp://127.0.0.1:22020/admin 或用户名",
                                    false,
                                );
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new("启动后将通过 --config-server 连接 Web 控制台，由服务端下发组网配置。")
                                        .size(FONT_XS)
                                        .color(DIM()),
                                );
                            } else {
                                field_label(ui, "网络密钥（可留空）");
                                text_input(ui, &mut dlg.secret, "用于验证节点归属", true);
                            }
                        });
                        if !dlg.web_managed {
                        glass_section(ui, "组网方式", |ui| {
                            ui.horizontal(|ui| {
                                let half = (ui.available_width() - 24.0) / 2.0;
                                ui.allocate_ui_with_layout(
                                    Vec2::new(half, 52.0),
                                    egui::Layout::top_down(egui::Align::LEFT),
                                    |ui| {
                                        if method_card(
                                            ui,
                                            dlg.method == 2,
                                            "独立网络",
                                            "本机作为根节点监听",
                                        ) {
                                            dlg.method = 2;
                                        }
                                    },
                                );
                                ui.add_space(8.0);
                                ui.allocate_ui_with_layout(
                                    Vec2::new(half, 52.0),
                                    egui::Layout::top_down(egui::Align::LEFT),
                                    |ui| {
                                        if method_card(
                                            ui,
                                            dlg.method == 1,
                                            "指定节点",
                                            "加入现有网络",
                                        ) {
                                            dlg.method = 1;
                                        }
                                    },
                                );
                            });
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(if dlg.method == 2 {
                                    "创建后会生成监听地址，其他节点加入时填写该地址。"
                                } else {
                                    "创建后请在「配置」页填写至少一个对等节点地址。"
                                })
                                .size(FONT_XS)
                                .color(DIM()),
                            );
                        });
                        glass_section(ui, "虚拟 IP", |ui| {
                            ui.horizontal(|ui| {
                                if kit::switch(ui, dlg.dhcp) {
                                    dlg.dhcp = !dlg.dhcp;
                                }
                                ui.label(
                                    RichText::new("DHCP 自动分配").size(FONT_BASE).color(TEXT()),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(
                                            RichText::new(if dlg.dhcp {
                                                "推荐"
                                            } else {
                                                "固定地址"
                                            })
                                            .size(FONT_XS)
                                            .color(if dlg.dhcp { OK() } else { DIM() }),
                                        );
                                    },
                                );
                            });
                            ui.add_space(3.0);
                            ui.label(
                                RichText::new(if dlg.dhcp {
                                    "由网络中的 DHCP 服务自动分配虚拟 IP。"
                                } else {
                                    "关闭后需在创建后的配置页填写固定虚拟 IP。"
                                })
                                .size(FONT_XS)
                                .color(DIM()),
                            );
                        });
                        }
                        ui.horizontal(|ui| {
                            if kit::button(
                                ui,
                                kit::Btn::new("取消").width(72.0).height(30.0),
                            )
                            .clicked()
                            {
                                cancel = true;
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if kit::button(
                                        ui,
                                        kit::Btn::new("创建实例")
                                            .kind(kit::BtnKind::Primary)
                                            .width(96.0)
                                            .height(30.0),
                                    )
                                    .clicked()
                                    {
                                        create = true;
                                    }
                                },
                            );
                        });
                    });
            }
            if create {
                self.create_instance(ctx);
            } else if cancel {
                self.new_dialog = None;
            }
        }

        if let Some((_id, name)) = self.confirm_delete.clone() {
            let mut confirmed = false;
            let mut cancel = ctx.input(|i| i.key_pressed(egui::Key::Escape));
            modal_scrim(ctx, "scrim-delete-instance");
            egui::Window::new("##delete-instance-dialog")
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .order(egui::Order::Foreground)
                .frame(glass_window_frame())
                .show(ctx, |ui| {
                    ui.set_width(380.0);
                    modal_header(ui, "删除网络实例", "该操作不可撤销", &mut cancel);
                    ui.label(
                        RichText::new(format!("确定要删除「{name}」吗？"))
                            .size(FONT_BODY)
                            .color(TEXT()),
                    );
                    ui.label(
                        RichText::new("本地配置会被移除；若网络正在运行将先自动断开。")
                            .size(FONT_SM)
                            .color(DIM()),
                    );
                    ui.add_space(14.0);
                    ui.horizontal(|ui| {
                        if kit::button(
                            ui,
                            kit::Btn::new("取消").width(72.0).height(30.0),
                        )
                        .clicked()
                        {
                            cancel = true;
                        }
                        ui.with_layout(
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                if kit::button(
                                    ui,
                                    kit::Btn::new("删除")
                                        .kind(kit::BtnKind::DangerSolid)
                                        .width(88.0)
                                        .height(30.0),
                                )
                                .clicked()
                                {
                                    confirmed = true;
                                }
                            },
                        );
                    });
                });
            if confirmed {
                self.delete_instance(ctx);
            } else if cancel {
                self.confirm_delete = None;
            }
        }

        if self.public_picker.is_some() {
            let mut refresh = false;
            let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
            let mut add_addr: Option<String> = None;
            {
                let picker = self.public_picker.as_mut().expect("checked");
                if let Some(rx) = &picker.rx {
                    if let Ok(result) = rx.try_recv() {
                        picker.rx = None;
                        match result {
                            Ok(nodes) => {
                                picker.nodes = nodes;
                                picker.error = None;
                            }
                            Err(e) => picker.error = Some(e),
                        }
                    }
                }
                modal_scrim(ctx, "scrim-public-picker");
                egui::Window::new("##public-node-picker")
                    .title_bar(false)
                    .collapsible(false)
                    .resizable(false)
                    .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                    .order(egui::Order::Foreground)
                    .frame(glass_window_frame())
                    .show(ctx, |ui| {
                        ui.set_width(600.0);
                        let subtitle = if picker.nodes.is_empty() {
                            "社区公共节点 · 延迟为本地 TCP 实测 · 可用率取近 24 小时".to_owned()
                        } else {
                            format!(
                                "社区公共节点 · 共 {} 个 · 延迟为本地 TCP 实测 · 可用率取近 24 小时",
                                picker.nodes.len()
                            )
                        };
                        modal_header(ui, "添加公共节点", &subtitle, &mut close);
                        ui.horizontal(|ui| {
                            let btn_w = 82.0;
                            let spinner_w = if picker.rx.is_some() { 22.0 } else { 0.0 };
                            let field_w =
                                (ui.available_width() - btn_w - spinner_w - 20.0).max(140.0);
                            ui.allocate_ui_with_layout(
                                Vec2::new(field_w, 30.0),
                                egui::Layout::top_down(egui::Align::LEFT),
                                |ui| {
                                    text_input(ui, &mut picker.query, "搜索名称 / 地址", false);
                                },
                            );
                            if kit::button(
                                ui,
                                kit::Btn::new("刷新列表").width(btn_w).height(30.0),
                            )
                            .clicked()
                            {
                                refresh = true;
                            }
                            if picker.rx.is_some() {
                                ui.spinner();
                            }
                        });
                        if picker.rx.is_some() {
                            ui.add_space(2.0);
                            ui.label(
                                RichText::new("正在拉取社区状态页并测速…")
                                    .size(FONT_XS)
                                    .color(DIM()),
                            );
                        }
                        if let Some(err) = &picker.error {
                            ui.add_space(2.0);
                            let msg = if picker.nodes.is_empty() {
                                format!("拉取失败：{err}")
                            } else {
                                format!("拉取失败：{err}（已显示内置备用节点）")
                            };
                            ui.label(RichText::new(msg).size(FONT_XS).color(WARN()));
                        }
                        ui.add_space(6.0);
                        let q = picker.query.trim().to_lowercase();
                        let filtered: Vec<usize> = picker
                            .nodes
                            .iter()
                            .enumerate()
                            .filter(|(_, n)| {
                                q.is_empty()
                                    || n.name.to_lowercase().contains(&q)
                                    || n.address.to_lowercase().contains(&q)
                            })
                            .map(|(i, _)| i)
                            .collect();
                        let domestic = filtered
                            .iter()
                            .filter(|&&i| !picker.nodes[i].overseas)
                            .count();
                        let overseas = filtered.len() - domestic;
                        if picker.nodes.is_empty() && picker.rx.is_none() && picker.error.is_none() {
                            ui.label(RichText::new("暂无节点列表").size(FONT_SM).color(DIM()));
                        } else if filtered.is_empty() && picker.rx.is_none() {
                            ui.label(RichText::new("没有匹配的节点").size(FONT_SM).color(DIM()));
                        }
                        let picker_h = (ctx.content_rect().height() - 230.0).clamp(220.0, 430.0);
                        ScrollArea::vertical()
                            .id_salt("public-node-list")
                            .max_height(picker_h)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                for section in [false, true] {
                                    let (label, count, accent) = if section {
                                        ("海外节点", overseas, RX())
                                    } else {
                                        ("国内节点", domestic, OK())
                                    };
                                    if count == 0 {
                                        continue;
                                    }
                                    group_header(ui, label, count, accent);
                                    for &i in
                                        filtered.iter().filter(|&&i| picker.nodes[i].overseas == section)
                                    {
                                        public_node_card(
                                            ui,
                                            &picker.nodes[i],
                                            &self.config.peer_urls,
                                            &mut add_addr,
                                        );
                                    }
                                    ui.add_space(4.0);
                                }
                            });
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new("点击「添加」写入对等节点列表，保存配置后生效。")
                                .size(FONT_XS)
                                .color(DIM()),
                        );
                    });
            }
            if refresh {
                self.refresh_public_picker();
            }
            if close {
                self.public_picker = None;
            }
            if let Some(addr) = add_addr {
                if !self.config.peer_urls.contains(&addr) {
                    self.config.peer_urls.push(addr);
                    self.config_dirty = true;
                    self.peer_urls_open = true;
                }
            }
        }

        if self.update_dialog {
            if let Some(offer) = self.update_offer.clone() {
                let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
                let mut later = false;
                let mut skip = false;
                let mut bg_download = false;
                let mut primary = false;
                let ready = self.update_phase == UpdatePhase::Ready;
                let downloading = self.update_phase == UpdatePhase::Downloading;
                modal_scrim(ctx, "scrim-app-update");
                egui::Window::new("##app-update-dialog")
                    .title_bar(false)
                    .collapsible(false)
                    .resizable(false)
                    .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                    .order(egui::Order::Foreground)
                    .frame(glass_window_frame())
                    .show(ctx, |ui| {
                        ui.set_width(500.0);
                        modal_header(
                            ui,
                            "发现客户端新版本",
                            &format!(
                                "当前 {VERSION} · 最新 {} · {}",
                                offer.display_version(),
                                if offer.service.is_some() {
                                    "含后台服务"
                                } else {
                                    "仅替换客户端程序"
                                }
                            ),
                            &mut close,
                        );
                        if !offer.notes.trim().is_empty() {
                            glass_section(ui, i18n::t("更新内容", "Release Notes"), |ui| {
                                ScrollArea::vertical()
                                    .id_salt("update-notes-scroll")
                                    .max_height(180.0)
                                    .auto_shrink([false, true])
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(offer.notes.trim())
                                                .size(FONT_SM)
                                                .color(MUTED()),
                                        );
                                    });
                            });
                        }
                        if downloading {
                            let (done, total) = self.update_progress;
                            let fraction = if total > 0 {
                                (done as f32 / total as f32).clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            ui.add(
                                egui::ProgressBar::new(fraction)
                                    .desired_width(ui.available_width())
                                    .text(format!(
                                        "{} / {}",
                                        service::format_bytes(done as f64),
                                        service::format_bytes(total as f64)
                                    )),
                            );
                        } else if ready {
                            ui.label(
                                RichText::new(if offer.service.is_some() {
                                    i18n::t(
                                        "更新包（含后台服务）已下载并通过 SHA-256 校验，重启客户端即可完成安装。",
                                        "Update (including background service) verified via SHA-256; restart to apply.",
                                    )
                                } else {
                                    i18n::t(
                                        "更新包已下载并通过 SHA-256 校验，重启客户端即可完成安装。",
                                        "Update verified via SHA-256; restart client to finish installing.",
                                    )
                                })
                                .size(FONT_SM)
                                .color(OK()),
                            );
                        } else {
                            ui.label(
                                RichText::new(if offer.service.is_some() {
                                    i18n::t(
                                        "本次更新同时包含后台服务升级，需要管理员授权，替换期间组网将短暂重连约 2 秒。",
                                        "Includes a background service update (requires elevation); active networks will briefly reconnect (~2s).",
                                    )
                                } else {
                                    i18n::t(
                                        "下载后需要管理员授权才能替换安装目录中的程序；正在运行的网络不会中断。",
                                        "Requires administrator elevation to replace the binary; active networks stay connected.",
                                    )
                                })
                                .size(FONT_SM)
                                .color(MUTED()),
                            );
                        }
                        if !ready && !downloading {
                            glass_section(ui, i18n::t("下载通道（支持断点续传）", "Download Channel (Resumable)"), |ui| {
                                ui.horizontal(|ui| {
                                    egui::ComboBox::from_id_salt("app-update-proxy-combo")
                                        .selected_text(self.proxy_label())
                                        .width(240.0)
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(
                                                &mut self.kernel_proxy,
                                                "direct".to_owned(),
                                                i18n::t("直连 GitHub", "Direct (GitHub)"),
                                            );
                                            let proxies = self.proxies.clone();
                                            for proxy in proxies {
                                                let value = format!("local:{}", proxy.addr);
                                                let label = format!("{} · {}", proxy.display_label(), proxy.addr);
                                                ui.selectable_value(&mut self.kernel_proxy, value, label);
                                            }
                                            ui.selectable_value(
                                                &mut self.kernel_proxy,
                                                "mirror".to_owned(),
                                                i18n::t("自定义加速前缀", "Custom Mirror"),
                                            );
                                        });
                                    if kit::button(
                                        ui,
                                        kit::Btn::new(i18n::t("检测本地代理", "Detect Proxy")).height(26.0),
                                    )
                                    .clicked()
                                    {
                                        let _ = self.actions.send(service::Action::DetectProxies);
                                    }
                                });
                                if self.kernel_proxy == "mirror" {
                                    ui.add_space(4.0);
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(i18n::t("加速前缀", "Mirror URL"))
                                                .size(FONT_SM)
                                                .color(MUTED()),
                                        );
                                        let width = (ui.available_width() - 4.0).max(160.0);
                                        ui.add_sized(
                                            [width, 26.0],
                                            egui::TextEdit::singleline(&mut self.custom_proxy)
                                                .hint_text("https://ghfast.top"),
                                        );
                                    });
                                }
                            });
                        }
                        if let Some(err) = &self.update_error {
                            ui.add_space(4.0);
                            ui.label(RichText::new(truncate(err, 96)).size(FONT_SM).color(WARN()));
                        }
                        if self.config_dirty && !downloading {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new("当前配置有未保存的修改，请先保存后再安装更新。")
                                    .size(FONT_XS)
                                    .color(WARN()),
                            );
                        }
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            let later_lbl = if downloading {
                                i18n::t("后台下载", "Background")
                            } else {
                                i18n::t("稍后", "Later")
                            };
                            if kit::button(ui, kit::Btn::new(later_lbl).width(78.0).height(30.0))
                                .clicked()
                            {
                                later = true;
                            }
                            if !ready
                                && !downloading
                                && kit::button(
                                    ui,
                                    kit::Btn::new(i18n::t("跳过此版本", "Skip"))
                                        .kind(kit::BtnKind::Ghost)
                                        .height(30.0),
                                )
                                .clicked()
                            {
                                skip = true;
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let label = if ready {
                                        i18n::t("重启并完成更新", "Restart & Update")
                                    } else if downloading {
                                        i18n::t("下载中…", "Downloading…")
                                    } else {
                                        i18n::t("立即更新", "Update Now")
                                    };
                                    if kit::button(
                                        ui,
                                        kit::Btn::new(label)
                                            .kind(kit::BtnKind::Primary)
                                            .width(126.0)
                                            .height(30.0)
                                            .enabled(!downloading),
                                    )
                                    .clicked()
                                    {
                                        primary = true;
                                    }
                                    if !ready
                                        && !downloading
                                        && kit::button(
                                            ui,
                                            kit::Btn::new(i18n::t("后台更新", "Update in Background"))
                                                .width(92.0)
                                                .height(30.0),
                                        )
                                        .clicked()
                                    {
                                        bg_download = true;
                                    }
                                },
                            );
                        });
                    });
                if skip {
                    self.skip_update(ctx);
                } else if later || close {
                    self.update_dialog = false;
                } else if bg_download {
                    self.start_update_download(ctx);
                    self.update_dialog = false;
                    self.toast(ctx, "已转入后台下载更新，完成后将自动提示", true);
                } else if primary {
                    if ready {
                        self.apply_update(ctx);
                    } else {
                        self.start_update_download(ctx);
                    }
                }
            } else {
                self.update_dialog = false;
            }
        }

        if self.remote_dialog.is_some() {
            let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
            let mut do_connect = false;
            let mut do_auto_discover = false;
            let mut do_save = false;
            let mut discovered_cache: Option<(String, u16)> = None;
            {
                let dlg = self.remote_dialog.as_mut().expect("checked");
                if let Some(rx) = &dlg.rx {
                    if let Ok(msg) = rx.try_recv() {
                        dlg.rx = None;
                        match msg {
                            RemoteMsg::Loaded(Ok(cfg)) => {
                                dlg.loading = false;
                                dlg.port_text = cfg.port.to_string();
                                dlg.persist_remote = cfg.can_overwrite;
                                discovered_cache = Some((dlg.host.trim().to_owned(), cfg.port));
                                dlg.orig = Some(cfg.clone());
                                dlg.edit = Some(cfg);
                                dlg.error = None;
                            }
                            RemoteMsg::Loaded(Err(e)) => {
                                dlg.loading = false;
                                dlg.error = Some(e);
                            }
                            RemoteMsg::Saved(Ok((updated, mode))) => {
                                dlg.saving = false;
                                // If remote virtual IPv4 changed, keep dialog host & port cache in sync.
                                if !updated.dhcp {
                                    let new_ip = updated.ipv4_addr.trim();
                                    let old_ip = dlg
                                        .orig
                                        .as_ref()
                                        .map(|o| o.ipv4_addr.trim())
                                        .unwrap_or("");
                                    if !new_ip.is_empty() && new_ip != old_ip && dlg.host.trim() == old_ip {
                                        dlg.host = new_ip.to_owned();
                                        discovered_cache = Some((new_ip.to_owned(), updated.port));
                                    }
                                }
                                dlg.orig = Some(updated.clone());
                                dlg.edit = Some(updated);
                                dlg.error = None;
                                dlg.saved_msg = Some(match mode {
                                    service::RemoteSaveMode::HotPatch => i18n::t(
                                        "配置已热更新并在远端生效（未中断网络；仅当前运行生效）",
                                        "Config hot-patched remotely (zero downtime; runtime only)",
                                    )
                                    .to_owned(),
                                    service::RemoteSaveMode::FullReload => i18n::t(
                                        "配置已持久化写入远端并重载生效（重启不丢失，网络名称与密钥已锁定）",
                                        "Config persisted and reloaded remotely (survives restarts)",
                                    )
                                    .to_owned(),
                                    service::RemoteSaveMode::NoChange => i18n::t(
                                        "配置无修改",
                                        "No changes to push",
                                    )
                                    .to_owned(),
                                });
                            }
                            RemoteMsg::Saved(Err(e)) => {
                                dlg.saving = false;
                                dlg.error = Some(e);
                            }
                        }
                    }
                }

                modal_scrim(ctx, "scrim-remote-rpc");
                egui::Window::new("##remote-rpc-dialog")
                    .title_bar(false)
                    .collapsible(false)
                    .resizable(false)
                    .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                    .order(egui::Order::Foreground)
                    .frame(glass_window_frame())
                    .show(ctx, |ui| {
                        ui.set_width(620.0);
                        let sub = if let Some(ed) = &dlg.edit {
                            let mode_tag = if ed.can_overwrite {
                                i18n::t("可完整修改", "Full + Hot")
                            } else {
                                i18n::t("仅热更新", "Hot-patch only")
                            };
                            format!(
                                "{} {} · RPC :{} · {}",
                                i18n::t("实例", "Instance"),
                                truncate(&ed.instance_id, 16),
                                ed.port,
                                mode_tag
                            )
                        } else {
                            i18n::t(
                                "通过 EasyTier 虚拟网直接读取并修改远端节点配置",
                                "Inspect and edit a remote peer's EasyTier config over virtual LAN",
                            )
                            .to_owned()
                        };
                        modal_header(
                            ui,
                            i18n::t("远程 RPC 配置", "Remote RPC Config"),
                            &sub,
                            &mut close,
                        );

                        ui.horizontal(|ui| {
                            ui.label(RichText::new(i18n::t("目标 IP", "Target IP")).size(FONT_SM).color(MUTED()));
                            ui.add_sized(
                                [165.0, FORM_ROW_H],
                                egui::TextEdit::singleline(&mut dlg.host).hint_text("10.126.126.2"),
                            );
                            ui.label(RichText::new(i18n::t("端口", "Port")).size(FONT_SM).color(MUTED()));
                            ui.add_sized(
                                [68.0, FORM_ROW_H],
                                egui::TextEdit::singleline(&mut dlg.port_text).hint_text("15888"),
                            );
                            if kit::button(
                                ui,
                                kit::Btn::new(if dlg.loading {
                                    i18n::t("探测中…", "Loading…")
                                } else {
                                    i18n::t("连接读取", "Connect")
                                })
                                .kind(kit::BtnKind::Primary)
                                .enabled(!dlg.loading && !dlg.saving)
                                .height(FORM_ROW_H),
                            )
                            .clicked()
                            {
                                do_connect = true;
                            }
                            if kit::button(
                                ui,
                                kit::Btn::new(i18n::t("自动发现", "Auto Detect"))
                                    .enabled(!dlg.loading && !dlg.saving)
                                    .height(FORM_ROW_H),
                            )
                            .on_hover_text(i18n::t(
                                "自动扫描 15888-15919 及已知端口并匹配该设备的实例",
                                "Scan 15888-15919 and known ports to match this peer's RPC instance",
                            ))
                            .clicked()
                            {
                                do_auto_discover = true;
                            }
                            if dlg.loading || dlg.saving {
                                ui.spinner();
                            }
                        });

                        if let Some(err) = &dlg.error {
                            ui.add_space(6.0);
                            ui.label(RichText::new(err).size(FONT_SM).color(ERR()));
                        }
                        if let Some(ok_msg) = &dlg.saved_msg {
                            ui.add_space(6.0);
                            ui.label(RichText::new(ok_msg).size(FONT_SM).color(OK()));
                        }

                        if let Some(edit) = dlg.edit.as_mut() {
                            ui.add_space(8.0);
                            let can_overwrite = edit.can_overwrite;
                            let tabs = [
                                i18n::t("基础与连接", "Basic & Peers"),
                                i18n::t("路由与转发", "Routes & Forward"),
                                i18n::t("安全与 IPv6", "Security & IPv6"),
                                i18n::t("高级网络", "Advanced"),
                            ];
                            if let Some(picked) = kit::segmented(
                                ui,
                                "remote-rpc-tabs",
                                &tabs,
                                dlg.tab,
                            ) {
                                dlg.tab = picked;
                            }
                            ui.add_space(6.0);

                            let max_h = (ctx.content_rect().height() - 280.0).clamp(220.0, 420.0);
                            ScrollArea::vertical()
                                .id_salt("remote-rpc-fields")
                                .max_height(max_h)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    match dlg.tab {
                                        0 => {
                                            glass_section(ui, i18n::t("基础信息", "Basic"), |ui| {
                                                if !edit.network_name.is_empty() {
                                                    ui.horizontal(|ui| {
                                                        form_label(ui, i18n::t("网络名称", "Network"));
                                                        ui.label(
                                                            RichText::new(format!(
                                                                "{}  ({})",
                                                                edit.network_name,
                                                                i18n::t("已锁定，避免断网", "Locked to avoid disconnect")
                                                            ))
                                                            .size(FONT_SM)
                                                            .color(DIM()),
                                                        );
                                                    });
                                                }
                                                text_row(
                                                    ui,
                                                    i18n::t("主机名", "Hostname"),
                                                    &mut edit.hostname,
                                                    "node-name",
                                                );
                                                ui.add_enabled_ui(can_overwrite, |ui| {
                                                    bool_toggle_row(
                                                        ui,
                                                        i18n::t("DHCP 自动分配 IPv4", "DHCP Auto IPv4"),
                                                        &mut edit.dhcp,
                                                    );
                                                });
                                                ui.add_enabled_ui(!edit.dhcp, |ui| {
                                                    ui.horizontal(|ui| {
                                                        form_label(ui, i18n::t("虚拟 IPv4", "Virtual IPv4"));
                                                        let w = (ui.available_width() - 80.0).max(120.0);
                                                        ui.add_sized(
                                                            [w, FORM_ROW_H],
                                                            egui::TextEdit::singleline(&mut edit.ipv4_addr)
                                                                .hint_text("10.126.126.2"),
                                                        );
                                                        ui.label(RichText::new("/").size(FONT_BASE).color(DIM()));
                                                        ui.add_sized(
                                                            [52.0, FORM_ROW_H],
                                                            egui::DragValue::new(&mut edit.ipv4_len)
                                                                .range(1..=32)
                                                                .speed(1.0),
                                                        );
                                                    });
                                                });
                                                text_row(
                                                    ui,
                                                    i18n::t("虚拟 IPv6", "Virtual IPv6"),
                                                    &mut edit.ipv6_addr,
                                                    "fd00::2/64",
                                                );
                                            });
                                            glass_section(ui, i18n::t("对等节点（Connectors）", "Peers (Connectors)"), |ui| {
                                                string_list(ui, &mut edit.peer_urls, "tcp://public.easytier.cn:11010");
                                            });
                                            glass_section(ui, i18n::t("监听器与映射监听", "Listeners"), |ui| {
                                                ui.label(
                                                    RichText::new(i18n::t("映射监听器（热更新）", "Mapped Listeners (Hot)"))
                                                        .size(FONT_SM)
                                                        .color(MUTED()),
                                                );
                                                string_list(ui, &mut edit.mapped_listeners, "tcp://1.2.3.4:11010");
                                                ui.add_space(4.0);
                                                ui.add_enabled_ui(can_overwrite, |ui| {
                                                    ui.label(
                                                        RichText::new(if can_overwrite {
                                                            i18n::t("本地监听地址（修改将重载实例）", "Listener URLs (Reloads instance)")
                                                        } else {
                                                            i18n::t("本地监听地址（远端只读，不可修改）", "Listener URLs (Read-only on remote)")
                                                        })
                                                        .size(FONT_SM)
                                                        .color(MUTED()),
                                                    );
                                                    string_list(ui, &mut edit.listener_urls, "tcp://0.0.0.0:11010");
                                                });
                                            });
                                        }
                                        1 => {
                                            glass_section(ui, i18n::t("路由与出口（热更新）", "Routes & Exit (Hot)"), |ui| {
                                                ui.label(
                                                    RichText::new(i18n::t(
                                                        "子网代理（支持 192.168.1.0/24 或 192.168.1.0/24->10.1.1.0/24）",
                                                        "Proxy CIDRs (supports src or src->mapped)",
                                                    ))
                                                    .size(FONT_SM)
                                                    .color(MUTED()),
                                                );
                                                string_list(ui, &mut edit.proxy_cidrs, "192.168.1.0/24");
                                                ui.add_space(4.0);
                                                ui.label(
                                                    RichText::new(i18n::t("手动路由 CIDR", "Manual Routes"))
                                                        .size(FONT_SM)
                                                        .color(MUTED()),
                                                );
                                                string_list(ui, &mut edit.routes, "10.20.0.0/16");
                                                ui.add_space(4.0);
                                                ui.label(
                                                    RichText::new(i18n::t("出口节点（IPv4 或 IPv6）", "Exit Nodes (IPv4/IPv6)"))
                                                        .size(FONT_SM)
                                                        .color(MUTED()),
                                                );
                                                string_list(ui, &mut edit.exit_nodes, "10.126.126.1");
                                            });
                                            glass_section(ui, i18n::t("端口转发（热更新）", "Port Forwards (Hot)"), |ui| {
                                                let mut remove_idx: Option<usize> = None;
                                                for (idx, pf) in edit.port_forwards.iter_mut().enumerate() {
                                                    ui.horizontal(|ui| {
                                                        let is_udp = pf.proto.eq_ignore_ascii_case("udp");
                                                        if kit::button(
                                                            ui,
                                                            kit::Btn::new(if is_udp { "UDP" } else { "TCP" })
                                                                .width(46.0)
                                                                .height(FORM_ROW_H),
                                                        )
                                                        .clicked()
                                                        {
                                                            pf.proto = if is_udp { "tcp".to_owned() } else { "udp".to_owned() };
                                                        }
                                                        ui.add_sized(
                                                            [105.0, FORM_ROW_H],
                                                            egui::TextEdit::singleline(&mut pf.bind_ip).hint_text("0.0.0.0"),
                                                        );
                                                        ui.add_sized(
                                                            [58.0, FORM_ROW_H],
                                                            egui::DragValue::new(&mut pf.bind_port).range(1..=65535),
                                                        );
                                                        ui.label(RichText::new("->").size(FONT_SM).color(DIM()));
                                                        ui.add_sized(
                                                            [105.0, FORM_ROW_H],
                                                            egui::TextEdit::singleline(&mut pf.dst_ip).hint_text("10.126.126.2"),
                                                        );
                                                        ui.add_sized(
                                                            [58.0, FORM_ROW_H],
                                                            egui::DragValue::new(&mut pf.dst_port).range(1..=65535),
                                                        );
                                                        ui.add_sized(
                                                            [(ui.available_width() - 34.0).max(70.0), FORM_ROW_H],
                                                            egui::TextEdit::singleline(&mut pf.comment).hint_text(i18n::t("备注", "Comment")),
                                                        );
                                                        if kit::button(
                                                            ui,
                                                            kit::Btn::new("×").width(26.0).height(FORM_ROW_H),
                                                        )
                                                        .clicked()
                                                        {
                                                            remove_idx = Some(idx);
                                                        }
                                                    });
                                                }
                                                if let Some(i) = remove_idx {
                                                    edit.port_forwards.remove(i);
                                                }
                                                if kit::button(
                                                    ui,
                                                    kit::Btn::new(i18n::t("+ 添加端口转发", "+ Add Port Forward"))
                                                        .height(26.0),
                                                )
                                                .clicked()
                                                {
                                                    edit.port_forwards.push(service::RemotePortForward {
                                                        proto: "tcp".to_owned(),
                                                        bind_ip: "0.0.0.0".to_owned(),
                                                        bind_port: 8080,
                                                        dst_ip: "10.126.126.2".to_owned(),
                                                        dst_port: 80,
                                                        comment: String::new(),
                                                    });
                                                }
                                            });
                                        }
                                        2 => {
                                            glass_section(ui, i18n::t("端口白名单（ACL，热更新）", "Port Whitelist (Hot)"), |ui| {
                                                ui.label(
                                                    RichText::new(i18n::t("TCP 端口白名单（例如 80、443、8000-9000）", "TCP Port Whitelist"))
                                                        .size(FONT_SM)
                                                        .color(MUTED()),
                                                );
                                                string_list(ui, &mut edit.tcp_whitelist, "80");
                                                ui.add_space(4.0);
                                                ui.label(
                                                    RichText::new(i18n::t("UDP 端口白名单（例如 53、5000-5100）", "UDP Port Whitelist"))
                                                        .size(FONT_SM)
                                                        .color(MUTED()),
                                                );
                                                string_list(ui, &mut edit.udp_whitelist, "53");
                                            });
                                            glass_section(ui, i18n::t("转发与公网 IPv6（热更新）", "Relay & Public IPv6 (Hot)"), |ui| {
                                                bool_toggle_row(
                                                    ui,
                                                    i18n::t("禁止转发数据（disable_relay_data）", "Disable Relay Data"),
                                                    &mut edit.disable_relay_data,
                                                );
                                                bool_toggle_row(
                                                    ui,
                                                    i18n::t("自动获取公网 IPv6（ipv6_public_addr_auto）", "Auto Public IPv6"),
                                                    &mut edit.ipv6_public_addr_auto,
                                                );
                                                bool_toggle_row(
                                                    ui,
                                                    i18n::t("提供公网 IPv6 地址（ipv6_public_addr_provider）", "Public IPv6 Provider"),
                                                    &mut edit.ipv6_public_addr_provider,
                                                );
                                                text_row(
                                                    ui,
                                                    i18n::t("公网 IPv6 前缀", "Public IPv6 Prefix"),
                                                    &mut edit.ipv6_public_addr_prefix,
                                                    "2001:db8::/64",
                                                );
                                            });
                                        }
                                        _ => {
                                            if !can_overwrite {
                                                ui.label(
                                                    RichText::new(i18n::t(
                                                        "远端实例为只读配置（例如命令行静态启动），以下高级参数仅查看；如需远程修改，请在远端使用可写配置文件或 --config-dir。",
                                                        "Remote instance is read-only; advanced settings below are view-only.",
                                                    ))
                                                    .size(FONT_SM)
                                                    .color(WARN()),
                                                );
                                                ui.add_space(4.0);
                                            }
                                            ui.add_enabled_ui(can_overwrite, |ui| {
                                                glass_section(ui, i18n::t("核心网络开关（修改将重载实例）", "Core Flags (Reloads instance)"), |ui| {
                                                    bool_toggle_row(ui, i18n::t("延迟优先模式（latency_first）", "Latency First"), &mut edit.latency_first);
                                                    bool_toggle_row(ui, i18n::t("允许作为出口节点（enable_exit_node）", "Enable Exit Node"), &mut edit.enable_exit_node);
                                                    bool_toggle_row(ui, i18n::t("启用 Magic DNS（enable_magic_dns）", "Enable Magic DNS"), &mut edit.enable_magic_dns);
                                                    bool_toggle_row(ui, i18n::t("私有模式（enable_private_mode）", "Private Mode"), &mut edit.enable_private_mode);
                                                    bool_toggle_row(ui, i18n::t("无 TUN 模式（no_tun）", "No TUN"), &mut edit.no_tun);
                                                    bool_toggle_row(ui, i18n::t("用户态协议栈（use_smoltcp）", "Use smoltcp"), &mut edit.use_smoltcp);
                                                    bool_toggle_row(ui, i18n::t("禁用 IPv6（disable_ipv6）", "Disable IPv6"), &mut edit.disable_ipv6);
                                                    bool_toggle_row(ui, i18n::t("多线程模式（multi_thread）", "Multi-thread"), &mut edit.multi_thread);
                                                    bool_toggle_row(ui, i18n::t("绑定物理网卡（bind_device）", "Bind Device"), &mut edit.bind_device);
                                                    bool_toggle_row(ui, i18n::t("系统转发子网代理（proxy_forward_by_system）", "Proxy Forward by System"), &mut edit.proxy_forward_by_system);
                                                    bool_toggle_row(ui, i18n::t("转发所有对等 RPC（relay_all_peer_rpc）", "Relay All Peer RPC"), &mut edit.relay_all_peer_rpc);
                                                    bool_toggle_row(ui, i18n::t("UDP 广播中继（enable_udp_broadcast_relay）", "UDP Broadcast Relay"), &mut edit.enable_udp_broadcast_relay);
                                                });
                                                glass_section(ui, i18n::t("隧道、打洞与 P2P", "Tunnels & P2P"), |ui| {
                                                    bool_toggle_row(ui, i18n::t("启用 KCP 代理（enable_kcp_proxy）", "Enable KCP Proxy"), &mut edit.enable_kcp_proxy);
                                                    bool_toggle_row(ui, i18n::t("禁用 KCP 输入（disable_kcp_input）", "Disable KCP Input"), &mut edit.disable_kcp_input);
                                                    bool_toggle_row(ui, i18n::t("启用 QUIC 代理（enable_quic_proxy）", "Enable QUIC Proxy"), &mut edit.enable_quic_proxy);
                                                    bool_toggle_row(ui, i18n::t("禁用 QUIC 输入（disable_quic_input）", "Disable QUIC Input"), &mut edit.disable_quic_input);
                                                    bool_toggle_row(ui, i18n::t("禁用 P2P（disable_p2p）", "Disable P2P"), &mut edit.disable_p2p);
                                                    bool_toggle_row(ui, i18n::t("仅允许 P2P（p2p_only）", "P2P Only"), &mut edit.p2p_only);
                                                    bool_toggle_row(ui, i18n::t("按需打洞（lazy_p2p）", "Lazy P2P"), &mut edit.lazy_p2p);
                                                    bool_toggle_row(ui, i18n::t("强制 P2P（need_p2p）", "Need P2P"), &mut edit.need_p2p);
                                                    bool_toggle_row(ui, i18n::t("禁用 UDP 打洞（disable_udp_hole_punching）", "Disable UDP Hole Punching"), &mut edit.disable_udp_hole_punching);
                                                    bool_toggle_row(ui, i18n::t("禁用 TCP 打洞（disable_tcp_hole_punching）", "Disable TCP Hole Punching"), &mut edit.disable_tcp_hole_punching);
                                                    bool_toggle_row(ui, i18n::t("禁用对称 NAT 打洞（disable_sym_hole_punching）", "Disable Sym Hole Punching"), &mut edit.disable_sym_hole_punching);
                                                    bool_toggle_row(ui, i18n::t("禁用 UPnP（disable_upnp）", "Disable UPnP"), &mut edit.disable_upnp);
                                                });
                                                glass_section(ui, i18n::t("加密、压缩与设备", "Crypto, Compression & Device"), |ui| {
                                                    bool_toggle_row(ui, i18n::t("禁用加密（disable_encryption）", "Disable Encryption"), &mut edit.disable_encryption);
                                                    text_row(ui, i18n::t("加密算法", "Encryption Algo"), &mut edit.encryption_algorithm, "aes-gcm / chacha20 / ...");
                                                    ui.horizontal(|ui| {
                                                        form_label(ui, i18n::t("数据压缩", "Compression"));
                                                        let zstd = edit.data_compress_algo == 2;
                                                        if let Some(p) = kit::segmented(
                                                            ui,
                                                            "remote-rpc-compress",
                                                            &[i18n::t("无", "None"), "Zstd"],
                                                            if zstd { 1 } else { 0 },
                                                        ) {
                                                            edit.data_compress_algo = if p == 1 { 2 } else { 1 };
                                                        }
                                                    });
                                                    text_row(ui, i18n::t("网卡名称", "Device Name"), &mut edit.dev_name, "easytier0");
                                                    ui.horizontal(|ui| {
                                                        form_label(ui, i18n::t("MTU（0=默认）", "MTU (0=default)"));
                                                        ui.add_sized([90.0, FORM_ROW_H], egui::DragValue::new(&mut edit.mtu).range(0..=9000));
                                                    });
                                                    ui.horizontal(|ui| {
                                                        form_label(ui, i18n::t("接收限速 B/s", "Recv Limit B/s"));
                                                        ui.add_sized([120.0, FORM_ROW_H], egui::DragValue::new(&mut edit.instance_recv_bps_limit).range(0..=u64::MAX));
                                                    });
                                                });
                                                glass_section(ui, i18n::t("中继网络白名单", "Relay Network Whitelist"), |ui| {
                                                    bool_toggle_row(ui, i18n::t("启用中继白名单", "Enable Relay Whitelist"), &mut edit.enable_relay_network_whitelist);
                                                    if edit.enable_relay_network_whitelist {
                                                        string_list(ui, &mut edit.relay_network_whitelist, "network-name");
                                                    }
                                                });
                                                glass_section(ui, i18n::t("SOCKS5 与 VPN Portal", "SOCKS5 & VPN Portal"), |ui| {
                                                    bool_toggle_row(ui, i18n::t("启用 SOCKS5 代理", "Enable SOCKS5"), &mut edit.enable_socks5);
                                                    if edit.enable_socks5 {
                                                        ui.horizontal(|ui| {
                                                            form_label(ui, i18n::t("SOCKS5 端口", "SOCKS5 Port"));
                                                            ui.add_sized([90.0, FORM_ROW_H], egui::DragValue::new(&mut edit.socks5_port).range(1..=65535));
                                                        });
                                                    }
                                                    bool_toggle_row(ui, i18n::t("启用 VPN Portal (WireGuard)", "Enable VPN Portal"), &mut edit.enable_vpn_portal);
                                                    if edit.enable_vpn_portal {
                                                        ui.horizontal(|ui| {
                                                            form_label(ui, i18n::t("监听端口", "Listen Port"));
                                                            ui.add_sized([90.0, FORM_ROW_H], egui::DragValue::new(&mut edit.vpn_portal_listen_port).range(1..=65535));
                                                        });
                                                        ui.horizontal(|ui| {
                                                            form_label(ui, i18n::t("客户端网段", "Client CIDR"));
                                                            let w = (ui.available_width() - 80.0).max(120.0);
                                                            ui.add_sized([w, FORM_ROW_H], egui::TextEdit::singleline(&mut edit.vpn_portal_client_network_addr).hint_text("10.14.14.0"));
                                                            ui.label(RichText::new("/").size(FONT_BASE).color(DIM()));
                                                            ui.add_sized([52.0, FORM_ROW_H], egui::DragValue::new(&mut edit.vpn_portal_client_network_len).range(1..=32));
                                                        });
                                                    }
                                                });
                                            });
                                        }
                                    }
                                });
                        }

                        ui.add_space(8.0);
                        let (dirty, must_reload, can_overwrite) = match (&dlg.orig, &dlg.edit) {
                            (Some(o), Some(e)) => {
                                (e.is_dirty(o), e.has_full_only_changes(o), e.can_overwrite)
                            }
                            _ => (false, false, false),
                        };
                        if can_overwrite {
                            ui.horizontal(|ui| {
                                let mut checked = must_reload || dlg.persist_remote;
                                ui.add_enabled_ui(!must_reload, |ui| {
                                    if ui
                                        .checkbox(
                                            &mut checked,
                                            RichText::new(i18n::t(
                                                "持久化到远端配置文件（重启不丢失，短暂重连 1~3 秒）",
                                                "Persist to remote config file (survives restarts; brief ~2s reload)",
                                            ))
                                            .size(FONT_SM)
                                            .color(MUTED()),
                                        )
                                        .changed()
                                    {
                                        dlg.persist_remote = checked;
                                    }
                                });
                            });
                            ui.add_space(4.0);
                        }
                        let needs_reload = must_reload || (can_overwrite && dlg.persist_remote);
                        ui.horizontal(|ui| {
                            if kit::button(ui, kit::Btn::new(i18n::t("关闭", "Close")).width(72.0).height(30.0))
                                .clicked()
                            {
                                close = true;
                            }
                            if dirty && needs_reload {
                                ui.label(
                                    RichText::new(i18n::t(
                                        "下发时远端将重载持久化，网络短暂重连",
                                        "Remote will persist and briefly reload",
                                    ))
                                    .size(FONT_XS)
                                    .color(WARN()),
                                );
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let save_lbl = if dlg.saving {
                                    i18n::t("下发中…", "Pushing…")
                                } else if !dirty {
                                    i18n::t("无修改", "No Changes")
                                } else if needs_reload {
                                    i18n::t("持久化并下发", "Persist & Push")
                                } else {
                                    i18n::t("热更新下发", "Hot Patch")
                                };
                                if kit::button(
                                    ui,
                                    kit::Btn::new(save_lbl)
                                        .kind(kit::BtnKind::Primary)
                                        .width(120.0)
                                        .height(30.0)
                                        .enabled(dirty && !dlg.saving && !dlg.loading),
                                )
                                .clicked()
                                {
                                    do_save = true;
                                }
                            });
                        });
                    });
            }
            if let Some((h, p)) = discovered_cache {
                if !h.is_empty() && p > 0 {
                    self.remote_port_cache.insert(h, p);
                }
            }
            if close {
                self.remote_dialog = None;
            } else if do_auto_discover {
                self.start_remote_load(ctx, true);
            } else if do_connect {
                self.start_remote_load(ctx, false);
            } else if do_save {
                self.start_remote_save(ctx);
            }
        }
    }

    fn display_ip(&self) -> String {
        if let Some(node) = &self.node {
            let ip = node.ipv4.split('/').next().unwrap_or("");
            if !ip.is_empty() {
                return ip.to_owned();
            }
        }
        if !self.config.dhcp {
            self.config.virtual_ipv4.trim().to_owned()
        } else {
            String::new()
        }
    }

    fn copy_ip(&mut self, ctx: &egui::Context) {
        let ip = self.display_ip();
        if !ip.is_empty() {
            ctx.copy_text(ip.clone());
            self.toast(ctx, format!("已复制虚拟 IP：{ip}"), true);
        }
    }

    fn process_events(&mut self, ctx: &egui::Context) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                service::Event::Service(state) => {
                    self.service_running = state.running;
                    self.service_error = state.error;
                    if state.running {
                        self.instances = state.instances;
                        if self.active.is_none()
                            || !self
                                .instances
                                .iter()
                                .any(|i| Some(i.id.as_str()) == self.active.as_deref())
                        {
                            if let Some(pending) = self
                                .pending_active
                                .clone()
                                .filter(|pid| self.instances.iter().any(|i| &i.id == pid))
                            {
                                self.pending_active = None;
                                self.set_active(pending);
                            } else if let Some(first) = self.instances.first() {
                                let id = first.id.clone();
                                self.set_active(id);
                            } else {
                                self.active = None;
                            }
                        }
                        if let Some(pending) = self.pending_active.clone() {
                            if self.instances.iter().any(|i| i.id == pending) {
                                self.pending_active = None;
                                self.set_active(pending);
                            }
                        }
                        if let Some((msg, ok)) = self.ensure_config() {
                            self.toast(ctx, msg, ok);
                        }
                        let running = self.active_running();
                        if self.prev_running && !running {
                            self.reset_session();
                        }
                        if !running {
                            self.peers.clear();
                            self.node = None;
                            self.routes.clear();
                            self.status_error = None;
                        }
                        self.prev_running = running;
                    } else {
                        self.instances.clear();
                        self.peers.clear();
                        self.node = None;
                        self.routes.clear();
                        self.prev_running = false;
                    }
                }
                service::Event::Status(update) => {
                    if Some(update.instance_id.as_str()) != self.active.as_deref() {
                        continue;
                    }
                    if let Some(node) = update.node {
                        self.node = Some(node);
                    }
                    if update.error.is_some() {
                        self.status_error = update.error;
                    } else {
                        self.status_error = None;
                        self.routes = update.routes;
                        self.peers = update.peers;
                        if self.selected_peer.map(|i| i >= self.peers.len()).unwrap_or(false) {
                            self.selected_peer = None;
                        }
                        self.busy = None;
                        self.update_traffic();
                    }
                }
                service::Event::Logs { instance_id, lines } => {
                    if Some(instance_id.as_str()) != self.active.as_deref() {
                        continue;
                    }
                    let incoming = classify_logs(&lines);
                    self.merge_logs(incoming);
                }
                service::Event::Action(result) => {
                    self.busy = None;
                    if result.ok
                        && self.backup_cfg.auto_backup
                        && !self.backup_cfg.passphrase.trim().is_empty()
                        && matches!(
                            result.label.as_str(),
                            "保存配置" | "新建网络" | "删除网络"
                        )
                    {
                        self.auto_backup_due = Some(Instant::now() + Duration::from_secs(3));
                    }
                    if !result.ok && result.label == "保存配置" {
                        self.config_dirty = true;
                    }
                    if !result.ok && (result.label == "新建网络" || result.label == "删除网络") {
                        self.pending_active = None;
                    }
                    if !result.ok && result.label == "内核更新" {
                        self.kernel = None;
                    }
                    self.toast(ctx, format!("{}：{}", result.label, result.message), result.ok);
                }
                service::Event::Kernel(progress) => {
                    let was_terminal = self.kernel.as_ref().map(|k| k.terminal()).unwrap_or(false);
                    if progress.terminal() && !was_terminal {
                        let ok = progress.status == "completed";
                        let message = if progress.message.is_empty() {
                            progress.phase_label().to_owned()
                        } else {
                            progress.message.clone()
                        };
                        self.toast(ctx, format!("内核更新：{message}"), ok);
                    }
                    self.kernel = Some(progress);
                }
                service::Event::Proxies(list) => {
                    self.proxies_scanned = true;
                    let count = list.len();
                    self.proxies = list;
                    if let Some(first) = self.proxies.first() {
                        if self.kernel_proxy == "direct" || self.kernel_proxy.is_empty() {
                            self.kernel_proxy = format!("local:{}", first.addr);
                        }
                        self.toast(ctx, format!("发现 {count} 个可用本地代理"), true);
                    } else {
                        self.toast(ctx, "未发现可用的本地代理，将使用直连", false);
                    }
                }
                service::Event::Releases(result) => {
                    self.releases_loading = false;
                    match result {
                        Ok(info) => {
                            let latest = info.latest.clone();
                            self.releases = Some(info);
                            self.releases_error = None;
                            if latest.is_none() {
                                self.toast(ctx, "未找到包含 Windows 资源包的最新版本", false);
                            }
                        }
                        Err(e) => {
                            self.releases_error = Some(e);
                        }
                    }
                }
                service::Event::Autostart(state) => {
                    let changed = self.autostart.is_none();
                    if changed || self.autostart.as_ref().map(|a| a.enabled != state.enabled).unwrap_or(false) {
                        self.autostart_min = state.minimized;
                    }
                    self.autostart = Some(state);
                }
            }
        }
    }

    fn status_text(&self) -> (&'static str, Color32) {
        if self.service_error.is_some() {
            return (i18n::t("后台服务不可用", "Service unavailable"), ERR());
        }
        let Some(inst) = self.active_instance() else {
            return (i18n::t("未选择网络", "No network selected"), MUTED());
        };
        match inst.observed.as_str() {
            "running" => (i18n::t("已连接", "Connected"), OK()),
            "starting" => (i18n::t("启动中", "Starting"), WARN()),
            "stopping" => (i18n::t("停止中", "Stopping"), WARN()),
            "failed" => (i18n::t("启动失败", "Failed"), ERR()),
            _ => (i18n::t("未运行", "Stopped"), MUTED()),
        }
    }

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        let w = ui.available_width();
        let p = ui.painter().clone();
        let ctx = ui.ctx().clone();

        let (brand, _) = ui.allocate_exact_size(Vec2::new(w, 44.0), Sense::hover());
        let icon_box = Rect::from_min_size(
            Pos2::new(brand.left(), brand.center().y - 14.0),
            Vec2::splat(28.0),
        );
        p.rect_filled(icon_box, CornerRadius::same(8), CARD());
        p.rect_stroke(icon_box, CornerRadius::same(8), Stroke::new(1.0, BORDER()), StrokeKind::Inside);
        let icon_rect = Rect::from_center_size(icon_box.center(), Vec2::splat(18.0));
        p.image(
            self.icon_tex.id(),
            icon_rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
        txt_bold(&p, Pos2::new(icon_box.right() + 9.0, brand.center().y - 8.0), Align2::LEFT_CENTER, "EasyTier", FONT_LG, TEXT());
        txt(&p, Pos2::new(icon_box.right() + 9.0, brand.center().y + 10.0), Align2::LEFT_CENTER, "Native Client", FONT_XS, DIM());
        let vw = text_w(VERSION, FONT_XS) + 12.0;
        let vpill = Rect::from_min_size(Pos2::new(brand.right() - vw, brand.center().y - 9.0), Vec2::new(vw, 18.0));
        p.rect_filled(vpill, CornerRadius::same(9), CARD());
        p.rect_stroke(vpill, CornerRadius::same(9), Stroke::new(1.0, BORDER()), StrokeKind::Inside);
        txt(&p, vpill.center(), Align2::CENTER_CENTER, VERSION, FONT_XS, MUTED());

        ui.add_space(10.0);
        ui.add_sized([w, CONTROL_H], egui::TextEdit::singleline(&mut self.search).hint_text(i18n::t("搜索网络", "Search networks")));
        ui.add_space(12.0);

        let time = ui.input(|i| i.time);
        let (lab, _) = ui.allocate_exact_size(Vec2::new(w, 18.0), Sense::hover());
        let query = self.search.trim().to_lowercase();
        let instances = self.instances.clone();
        let visible: Vec<&service::Instance> = instances
            .iter()
            .filter(|i| query.is_empty() || i.name.to_lowercase().contains(&query))
            .collect();
        let count_label = if query.is_empty() {
            if i18n::is_en() {
                format!("{}", instances.len())
            } else {
                format!("{} 个", instances.len())
            }
        } else {
            format!("{}/{}", visible.len(), instances.len())
        };
        txt(&p, Pos2::new(lab.left() + 2.0, lab.center().y), Align2::LEFT_CENTER, i18n::t("网络", "NETWORKS"), FONT_SM, DIM());
        txt(&p, Pos2::new(lab.right() - 2.0, lab.center().y), Align2::RIGHT_CENTER, count_label, FONT_XS, DIM());

        let active = self.active.clone();
        let mut clicked: Option<String> = None;
        let no_matches = visible.is_empty() && !self.instances.is_empty();
        let rows = if self.font_loaded { 1.0 } else { 2.0 };
        let gap_y = ui.spacing().item_spacing.y;
        let footer_h = 10.0 + 34.0 + 8.0 + CONTROL_H + 10.0 + (16.0 + rows * 16.0) + gap_y * 4.0;
        let list_h = (ui.available_height() - footer_h).max(64.0);

        ScrollArea::vertical()
            .id_salt("sidebar-instances")
            .max_height(list_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let lp = ui.painter().clone();
                let lw = ui.available_width();
                for inst in visible {
                    let selected = active.as_deref() == Some(inst.id.as_str());
                    let (item, resp) = ui.allocate_exact_size(Vec2::new(lw, 56.0), Sense::click());
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if selected {
                        lp.rect_filled(
                            item.translate(Vec2::new(0.0, 1.5)),
                            CornerRadius::same(RADIUS),
                            Color32::from_black_alpha(if is_light() { 12 } else { 26 }),
                        );
                        lp.rect_filled(item, CornerRadius::same(RADIUS), CARD());
                        lp.rect_stroke(
                            item,
                            CornerRadius::same(RADIUS),
                            Stroke::new(1.0, ACCENT().gamma_multiply(if is_light() { 0.35 } else { 0.42 })),
                            StrokeKind::Inside,
                        );
                        lp.rect_filled(
                            Rect::from_min_size(Pos2::new(item.left() + 1.0, item.top() + 11.0), Vec2::new(3.0, item.height() - 22.0)),
                            CornerRadius::same(2),
                            ACCENT(),
                        );
                    } else if resp.hovered() {
                        lp.rect_filled(item, CornerRadius::same(RADIUS), HOVER_WEAK().gamma_multiply(0.65));
                    }
                    if selected {
                        txt_bold(&lp, Pos2::new(item.left() + 14.0, item.top() + 9.0), Align2::LEFT_TOP, truncate(&inst.name, 14), FONT_BODY, TEXT());
                    } else {
                        txt(&lp, Pos2::new(item.left() + 14.0, item.top() + 9.0), Align2::LEFT_TOP, truncate(&inst.name, 14), FONT_BODY, MUTED());
                    }
                    let sub = truncate(&inst.status_label(), 16);
                    txt(&lp, Pos2::new(item.left() + 14.0, item.bottom() - 9.0), Align2::LEFT_BOTTOM, sub, FONT_SM, if selected { MUTED() } else { DIM() });
                    kit::status_dot(&lp, Pos2::new(item.right() - 16.0, item.center().y), 4.0, &inst.observed, time);
                    if resp.clicked() {
                        clicked = Some(inst.id.clone());
                    }
                    ui.add_space(6.0);
                }

                if self.instances.is_empty() {
                    let (empty, _) = ui.allocate_exact_size(Vec2::new(lw, 44.0), Sense::hover());
                    let message = if let Some(err) = &self.service_error {
                        format!("{}\n{err}", i18n::t("服务不可用", "Service unavailable"))
                    } else if self.service_running {
                        i18n::t("暂无网络实例", "No networks yet").to_owned()
                    } else {
                        i18n::t("正在连接后台服务…", "Connecting to service…").to_owned()
                    };
                    txt(&lp, Pos2::new(empty.left() + 4.0, empty.top()), Align2::LEFT_TOP, message, FONT_SM, DIM());
                } else if no_matches {
                    let (empty, _) = ui.allocate_exact_size(Vec2::new(lw, 32.0), Sense::hover());
                    txt(&lp, Pos2::new(empty.left() + 4.0, empty.top() + 4.0), Align2::LEFT_TOP, i18n::t("没有匹配的网络", "No matching networks"), FONT_SM, DIM());
                }
            });

        if let Some(id) = clicked {
            self.set_active(id);
            if self.tab == Tab::Settings {
                self.tab = Tab::Status;
            }
        }

        let (sep, _) = ui.allocate_exact_size(Vec2::new(w, 10.0), Sense::hover());
        p.line_segment(
            [Pos2::new(sep.left(), sep.center().y), Pos2::new(sep.right(), sep.center().y)],
            Stroke::new(1.0, BORDER().gamma_multiply(0.65)),
        );

        // Global Settings entry decoupled from per-network tabs
        let settings_active = self.tab == Tab::Settings;
        let (srect, sresp) = ui.allocate_exact_size(Vec2::new(w, 34.0), Sense::click());
        if sresp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if settings_active {
            p.rect_filled(srect, CornerRadius::same(RADIUS), CARD());
            p.rect_stroke(
                srect,
                CornerRadius::same(RADIUS),
                Stroke::new(1.0, ACCENT().gamma_multiply(0.45)),
                StrokeKind::Inside,
            );
        } else if sresp.hovered() {
            p.rect_filled(srect, CornerRadius::same(RADIUS), HOVER_WEAK().gamma_multiply(0.65));
        }
        icons::draw(
            &p,
            icons::Icon::Gear,
            Rect::from_center_size(Pos2::new(srect.left() + 18.0, srect.center().y), Vec2::splat(15.0)),
            if settings_active { ACCENT() } else { MUTED() },
        );
        if settings_active {
            txt_bold(
                &p,
                Pos2::new(srect.left() + 34.0, srect.center().y),
                Align2::LEFT_CENTER,
                i18n::t("全局设置", "Settings"),
                FONT_BASE,
                TEXT(),
            );
        } else {
            txt(
                &p,
                Pos2::new(srect.left() + 34.0, srect.center().y),
                Align2::LEFT_CENTER,
                i18n::t("全局设置", "Settings"),
                FONT_BASE,
                MUTED(),
            );
        }
        if sresp.clicked() {
            self.tab = Tab::Settings;
        }
        ui.add_space(8.0);

        let (row, _) = ui.allocate_exact_size(Vec2::new(w, CONTROL_H), Sense::hover());
        let bw = (w - 16.0) / 3.0;
        let has_active = self.active_instance().is_some();
        let actions = [
            (i18n::t("新建网络", "New Network"), true),
            (i18n::t("克隆当前网络", "Clone Network"), has_active),
            (i18n::t("刷新实例列表", "Refresh"), true),
        ];
        for (i, (tip, enabled)) in actions.iter().enumerate() {
            let r = Rect::from_min_size(Pos2::new(row.left() + i as f32 * (bw + 8.0), row.top()), Vec2::new(bw, CONTROL_H));
            let resp = ui.interact(r, egui::Id::new(("sidebar-action", i)), if *enabled { Sense::click() } else { Sense::hover() });
            let resp = if *enabled {
                resp.on_hover_text(*tip)
            } else {
                resp.on_hover_text(i18n::t("先选择一个网络", "Select a network first"))
            };
            let hovered = resp.hovered() && *enabled;
            let fill = if hovered { CARD_HI() } else { CARD() };
            p.rect_filled(r, CornerRadius::same(RADIUS), fill);
            p.rect_stroke(r, CornerRadius::same(RADIUS), Stroke::new(1.0, if hovered { HOVER_STROKE() } else { BORDER() }), StrokeKind::Inside);
            let col = if *enabled {
                if hovered { TEXT() } else { MUTED() }
            } else {
                DIM()
            };
            let icon = match i {
                0 => icons::Icon::Plus,
                1 => icons::Icon::Clone,
                _ => icons::Icon::Refresh,
            };
            icons::draw(&p, icon, Rect::from_center_size(r.center(), Vec2::splat(16.0)), col);
            if hovered {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if resp.clicked() && *enabled {
                if i == 0 {
                    self.open_new_dialog();
                } else if i == 1 {
                    self.clone_instance(&ctx);
                } else {
                    let _ = self.actions.send(service::Action::Refresh);
                    self.toast(&ctx, "已请求刷新", true);
                }
            }
        }

        ui.add_space(10.0);
        let rows = if self.font_loaded { 1.0 } else { 2.0 };
        let (foot, _) = ui.allocate_exact_size(Vec2::new(w, 16.0 + rows * 16.0), Sense::hover());
        let (foot_text, foot_color) = if let Some(err) = &self.service_error {
            (format!("{} · {}", i18n::t("服务不可用", "Service offline"), truncate(err, 24)), ERR())
        } else if self.service_running {
            (i18n::t("已连接后台服务", "Service connected").to_owned(), OK())
        } else {
            (i18n::t("正在连接后台服务…", "Connecting to service…").to_owned(), DIM())
        };
        txt(&p, Pos2::new(foot.left() + 2.0, foot.top()), Align2::LEFT_TOP, foot_text, FONT_SM, foot_color);
        if !self.font_loaded {
            txt(&p, Pos2::new(foot.left() + 2.0, foot.top() + 16.0), Align2::LEFT_TOP, "CJK 字体缺失，中文将显示为方块", FONT_SM, ERR());
        }
    }

    fn topbar(&mut self, ui: &mut egui::Ui) {
        let w = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 56.0), Sense::hover());
        let p = ui.painter().clone();
        let ctx = ui.ctx().clone();

        if self.tab == Tab::Settings {
            txt_bold(
                &p,
                Pos2::new(rect.left() + 2.0, rect.center().y),
                Align2::LEFT_CENTER,
                i18n::t("全局设置", "Settings"),
                FONT_LG,
                TEXT(),
            );
            if self.active_instance().is_some() {
                let back_w = 96.0;
                let back_r = Rect::from_min_size(
                    Pos2::new(rect.right() - back_w - 2.0, rect.center().y - CONTROL_H / 2.0),
                    Vec2::new(back_w, CONTROL_H),
                );
                if kit::button_at(
                    ui,
                    ui.make_persistent_id("settings-back"),
                    back_r,
                    kit::Btn::new(i18n::t("返回网络", "Back")).width(back_w),
                )
                .clicked()
                {
                    self.tab = Tab::Status;
                }
            }
            p.line_segment(
                [Pos2::new(rect.left(), rect.bottom() - 0.5), Pos2::new(rect.right(), rect.bottom() - 0.5)],
                Stroke::new(1.0, BORDER()),
            );
            return;
        }

        let name = self.active_name();
        let (status, _) = self.status_text();
        let observed = self
            .active_instance()
            .map(|i| i.observed.clone())
            .unwrap_or_default();
        let time = ui.input(|i| i.time);
        let tab_items: Vec<(icons::Icon, &str)> = NETWORK_TABS
            .iter()
            .map(|tab| (tab_icon(*tab), tab_label(*tab)))
            .collect();
        let total = kit::tab_bar_icons_width(&tab_items);
        let tabs = Rect::from_min_size(
            Pos2::new(rect.right() - total - 2.0, rect.center().y - 16.0),
            Vec2::new(total, 32.0),
        );
        let selected = NETWORK_TABS.iter().position(|tab| *tab == self.tab).unwrap_or(0);
        if let Some(i) = kit::tab_bar_icons_at(ui, tabs, "main-tabs", &tab_items, selected) {
            self.tab = NETWORK_TABS[i];
        }

        let btn_w = 104.0;
        let button = Rect::from_min_size(
            Pos2::new(tabs.left() - btn_w - 10.0, rect.center().y - CONTROL_H / 2.0),
            Vec2::new(btn_w, CONTROL_H),
        );
        let transitioning = matches!(observed.as_str(), "starting" | "stopping");
        let has_instance = self.active_instance().is_some();
        let enabled = has_instance && self.busy.is_none() && !transitioning;
        let running = self.active_running();
        let label = if let Some(busy) = self.busy {
            busy
        } else if observed == "starting" {
            i18n::t("启动中…", "Starting…")
        } else if observed == "stopping" {
            i18n::t("停止中…", "Stopping…")
        } else if running {
            i18n::t("停止网络", "Stop")
        } else {
            i18n::t("启动网络", "Start")
        };
        let kind = if running {
            kit::BtnKind::DangerSolid
        } else {
            kit::BtnKind::Primary
        };
        let run_toggle_id = ui.make_persistent_id("run-toggle");
        let mut toggle_btn = kit::Btn::new(label).kind(kind).enabled(enabled).width(btn_w);
        if !transitioning && self.busy.is_none() {
            toggle_btn = toggle_btn.icon(if running { icons::Icon::Stop } else { icons::Icon::Play });
        }
        let resp = kit::button_at(ui, run_toggle_id, button, toggle_btn);
        if resp.clicked() && enabled {
            self.toggle_running(&ctx);
        }

        let mut left_limit = button.left() - 10.0;
        if running {
            let restart = Rect::from_min_size(
                Pos2::new(button.left() - CONTROL_H - 6.0, button.top()),
                Vec2::splat(CONTROL_H),
            );
            left_limit = restart.left() - 10.0;
            let restart_id = ui.make_persistent_id("run-restart");
            if kit::icon_button_at(ui, restart_id, restart, icons::Icon::Restart, i18n::t("重启网络", "Restart network"), enabled)
                .clicked()
                && enabled
            {
                self.restart_network(&ctx);
            }
        }

        if let Some(offer) = self.update_offer.clone() {
            let label = if self.update_phase == UpdatePhase::Ready {
                i18n::t("更新已就绪", "Update ready").to_owned()
            } else if i18n::is_en() {
                format!("Update v{}", offer.version)
            } else {
                format!("可更新 v{}", offer.version)
            };
            let chip_w = text_w(&label, FONT_SM) + 22.0;
            let chip = Rect::from_min_size(
                Pos2::new(left_limit - chip_w, rect.center().y - 13.0),
                Vec2::new(chip_w, 26.0),
            );
            left_limit = chip.left() - 10.0;
            let resp = ui.interact(chip, egui::Id::new("update-chip"), Sense::click());
            let hovered = resp.hovered();
            p.rect_filled(
                chip,
                CornerRadius::same(13),
                ACCENT().gamma_multiply(if hovered { 0.22 } else { 0.13 }),
            );
            txt_bold(&p, chip.center(), Align2::CENTER_CENTER, &label, FONT_SM, ACCENT());
            if hovered {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if resp.clicked() {
                self.update_dialog = true;
            }
        }

        let avail_name = (left_limit - rect.left() - 16.0).max(60.0);
        let max_name_chars = ((avail_name / 12.0) as usize).max(6);
        let short_name = truncate(&name, max_name_chars);
        let name_w = text_w(&short_name, FONT_LG);
        txt_bold(&p, Pos2::new(rect.left() + 2.0, rect.center().y), Align2::LEFT_CENTER, &short_name, FONT_LG, TEXT());
        if rect.left() + 26.0 + name_w + text_w(status, FONT_SM) < left_limit {
            kit::status_dot(&p, Pos2::new(rect.left() + 14.0 + name_w, rect.center().y), 3.5, &observed, time);
            txt(&p, Pos2::new(rect.left() + 24.0 + name_w, rect.center().y), Align2::LEFT_CENTER, status, FONT_SM, MUTED());
        }

        p.line_segment([Pos2::new(rect.left(), rect.bottom() - 0.5), Pos2::new(rect.right(), rect.bottom() - 0.5)], Stroke::new(1.0, BORDER()));
    }

    fn empty_state(&mut self, ui: &mut egui::Ui, p: &egui::Painter, title: &str, message: &str, action: Option<&str>) {
        let w = ui.available_width();
        let (r, _) = ui.allocate_exact_size(Vec2::new(w, 180.0), Sense::hover());
        card(p, r);
        txt(p, Pos2::new(r.left() + 24.0, r.top() + 28.0), Align2::LEFT_TOP, title, FONT_LG, TEXT());
        txt(p, Pos2::new(r.left() + 24.0, r.top() + 60.0), Align2::LEFT_TOP, message, FONT_BASE, MUTED());
        if let Some(label) = action {
            let button = Rect::from_min_size(Pos2::new(r.left() + 24.0, r.top() + 100.0), Vec2::new(110.0, 32.0));
            let ctx = ui.ctx().clone();
            let action_id = ui.make_persistent_id(("empty-action", label));
            if kit::button_at(
                ui,
                action_id,
                button,
                kit::Btn::new(label)
                    .kind(kit::BtnKind::Primary)
                    .width(110.0)
                    .height(32.0),
            )
            .clicked()
            {
                if !self.service_running {
                    let _ = self.actions.send(service::Action::StartService);
                    self.toast(&ctx, "正在启动后台服务…", true);
                } else {
                    self.toggle_running(&ctx);
                }
            }
        }
    }

    fn effective_proxy(&self) -> String {
        let value = self.kernel_proxy.trim();
        if value == "mirror" {
            self.custom_proxy.trim().to_owned()
        } else if value.is_empty() {
            "direct".to_owned()
        } else {
            value.to_owned()
        }
    }

    fn start_kernel_update(&mut self, ctx: &egui::Context) {
        if !self.service_running {
            self.toast(ctx, "后台服务不可用，无法更新内核", false);
            return;
        }
        if self.kernel.as_ref().map(|k| !k.terminal()).unwrap_or(false) {
            return;
        }
        let proxy = self.effective_proxy();
        if proxy.is_empty() {
            self.toast(ctx, "请填写镜像前缀，或改用直连 / 本地代理", false);
            return;
        }
        let target = if self.selected_version.trim().is_empty() {
            None
        } else {
            Some(self.selected_version.trim().to_owned())
        };
        self.kernel = Some(service::KernelProgress {
            status: "queued".to_owned(),
            phase: "queued".to_owned(),
            message: "正在提交更新任务…".to_owned(),
            ..Default::default()
        });
        let _ = self.actions.send(service::Action::KernelStart { proxy, target });
    }

    fn start_update_check(&mut self, ctx: &egui::Context, manual: bool) {
        if self.update_rx.is_some() || self.update_phase != UpdatePhase::Idle {
            return;
        }
        self.update_manual = manual;
        self.update_phase = UpdatePhase::Checking;
        self.update_error = None;
        self.next_update_check = Instant::now() + Duration::from_secs(6 * 3600);
        let proxy = self.effective_proxy();
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = updater::check(&proxy);
            let _ = tx.send(UpdateMsg::Checked(result));
            ctx.request_repaint();
        });
        self.update_rx = Some(rx);
    }

    fn start_update_download(&mut self, ctx: &egui::Context) {
        let Some(mut offer) = self.update_offer.clone() else {
            return;
        };
        if self.update_phase != UpdatePhase::Idle {
            return;
        }
        // Always honor the user's latest proxy/mirror selection at download time.
        let latest_proxy = updater::resolve_proxy(&self.effective_proxy());
        offer.proxy = latest_proxy;
        self.update_offer = Some(offer.clone());
        self.update_phase = UpdatePhase::Downloading;
        self.update_progress = (0, offer.size);
        self.update_error = None;
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut last = Instant::now();
            let result = updater::download(&offer, |done, total| {
                if last.elapsed() >= Duration::from_millis(200) {
                    last = Instant::now();
                    let _ = tx.send(UpdateMsg::Progress(done, total));
                    ctx.request_repaint();
                }
            });
            let _ = tx.send(UpdateMsg::Downloaded(result));
            ctx.request_repaint();
        });
        self.update_rx = Some(rx);
    }

    fn apply_update(&mut self, ctx: &egui::Context) {
        if self.config_dirty {
            self.toast(ctx, "请先保存当前配置修改后再安装更新", false);
            self.tab = Tab::Config;
            return;
        }
        let Some(path) = self.update_file.clone() else {
            self.toast(ctx, "更新包尚未下载完成", false);
            return;
        };
        match updater::apply(&path) {
            Ok(()) => {
                self.update_dialog = false;
                self.toast(ctx, "已启动更新程序，请在管理员授权中确认", true);
            }
            Err(e) => self.toast(ctx, e, false),
        }
    }

    fn skip_update(&mut self, ctx: &egui::Context) {
        let Some(key) = self.update_offer.as_ref().map(|o| o.skip_key()) else {
            return;
        };
        settings::write_skip_version(&key);
        self.update_skipped = Some(key);
        self.update_dialog = false;
        self.toast(ctx, "已跳过该版本，手动检查仍会提示", true);
    }

    fn start_backup_all(&mut self, ctx: &egui::Context, force: bool, auto_triggered: bool) {
        if self.backup_busy {
            return;
        }
        backup::save_config(&self.backup_cfg);
        let items: Vec<backup::BackupInstance> = self
            .instances
            .iter()
            .map(backup::BackupInstance::from)
            .collect();
        if items.is_empty() {
            if !auto_triggered {
                self.toast(ctx, i18n::t("当前没有可备份的网络实例", "No networks to back up"), false);
            }
            return;
        }
        let cfg = self.backup_cfg.clone();
        let proxy = self.effective_proxy();
        let (tx, rx) = std::sync::mpsc::channel();
        self.backup_rx = Some(rx);
        self.backup_busy = true;
        if force {
            self.backup_conflict = None;
        }
        if !auto_triggered {
            self.backup_status = Some((
                i18n::t("正在加密并上传到已启用渠道…", "Encrypting and uploading to enabled channels…").to_owned(),
                true,
            ));
        }
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            let res = backup::backup_all(&cfg, &items, &proxy, force, auto_triggered);
            let _ = tx.send(BackupMsg::BackedUp {
                auto_triggered,
                result: res,
            });
            repaint.request_repaint();
        });
    }

    fn start_restore_opts(
        &mut self,
        ctx: &egui::Context,
        channel: backup::Channel,
        replace: bool,
        then_backup: bool,
    ) {
        if self.backup_busy {
            return;
        }
        backup::save_config(&self.backup_cfg);
        let cfg = self.backup_cfg.clone();
        let proxy = self.effective_proxy();
        let (tx, rx) = std::sync::mpsc::channel();
        self.backup_rx = Some(rx);
        self.backup_busy = true;
        self.backup_conflict = None;
        self.backup_status = Some((
            format!(
                "{} {}…",
                i18n::t("正在下载并解密备份：", "Downloading and decrypting from"),
                channel.label()
            ),
            true,
        ));
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            let result = backup::restore_from(channel, &cfg, &proxy);
            let _ = tx.send(BackupMsg::Restored {
                channel,
                replace,
                then_backup,
                result,
            });
            repaint.request_repaint();
        });
    }

    fn start_restore(&mut self, ctx: &egui::Context, channel: backup::Channel) {
        let replace = self.backup_restore_replace;
        self.start_restore_opts(ctx, channel, replace, false);
    }

    fn start_github_device_login(&mut self, ctx: &egui::Context) {
        self.cancel_github_device_login();
        backup::save_config(&self.backup_cfg);
        let client_id = backup::effective_github_client_id(&self.backup_cfg);
        if client_id.is_empty() {
            let msg = "请先填写 GitHub OAuth App Client ID（或在高级设置中填写 Token）".to_owned();
            self.backup_status = Some((msg.clone(), false));
            self.toast(ctx, msg, false);
            return;
        }
        let proxy = self.effective_proxy();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancel_bg = cancel.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.backup_device_cancel = Some(cancel);
        self.backup_device_rx = Some(rx);
        self.backup_device_code = None;
        self.backup_status = Some(("正在向 GitHub 请求设备授权码…".to_owned(), true));
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            match backup::start_github_device_flow(&client_id, &proxy) {
                Ok(info) => {
                    let info_clone = info.clone();
                    let _ = tx.send(BackupMsg::DeviceCode(Ok(info)));
                    repaint.request_repaint();
                    let token_res =
                        backup::poll_github_device_token(&client_id, &info_clone, &proxy, &cancel_bg);
                    let _ = tx.send(BackupMsg::DeviceToken(token_res));
                    repaint.request_repaint();
                }
                Err(e) => {
                    let _ = tx.send(BackupMsg::DeviceCode(Err(e)));
                    repaint.request_repaint();
                }
            }
        });
    }

    fn cancel_github_device_login(&mut self) {
        if let Some(flag) = self.backup_device_cancel.take() {
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.backup_device_code = None;
        self.backup_device_rx = None;
    }

    fn poll_backup(&mut self, ctx: &egui::Context) {
        // Poll GitHub Device Flow messages independently so user can cancel anytime.
        let mut device_msgs = Vec::new();
        let mut device_done = false;
        if let Some(rx) = self.backup_device_rx.as_ref() {
            loop {
                match rx.try_recv() {
                    Ok(m) => device_msgs.push(m),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        device_done = true;
                        break;
                    }
                }
            }
        }
        if device_done {
            self.backup_device_rx = None;
            self.backup_device_cancel = None;
        }
        for dmsg in device_msgs {
            match dmsg {
                BackupMsg::DeviceCode(Ok(info)) => {
                    ctx.copy_text(info.user_code.clone());
                    open_browser(ctx, &info.verification_uri);
                    self.backup_status = Some((
                        format!("设备码 {} 已复制并打开浏览器，请在 GitHub 页面粘贴授权…", info.user_code),
                        true,
                    ));
                    self.toast(ctx, format!("设备码 {} 已复制，请在浏览器完成授权", info.user_code), true);
                    self.backup_device_code = Some(info);
                }
                BackupMsg::DeviceCode(Err(e)) => {
                    self.backup_device_code = None;
                    self.backup_device_rx = None;
                    self.backup_device_cancel = None;
                    self.backup_status = Some((e.clone(), false));
                    self.toast(ctx, e, false);
                }
                BackupMsg::DeviceToken(Ok((token, user))) => {
                    self.backup_device_code = None;
                    self.backup_device_rx = None;
                    self.backup_device_cancel = None;
                    self.backup_cfg.gist_token = token;
                    self.backup_cfg.gist_user = user.clone();
                    self.backup_cfg.gist_enabled = true;
                    backup::save_config(&self.backup_cfg);
                    let who = if user.is_empty() {
                        "GitHub".to_owned()
                    } else {
                        format!("@{user}")
                    };
                    let msg = format!("已成功授权 {who}，现在可直接一键加密备份或恢复！");
                    self.backup_status = Some((msg.clone(), true));
                    self.toast(ctx, msg, true);
                }
                BackupMsg::DeviceToken(Err(e)) => {
                    self.backup_device_code = None;
                    self.backup_device_rx = None;
                    self.backup_device_cancel = None;
                    self.backup_status = Some((e.clone(), false));
                    self.toast(ctx, e, false);
                }
                _ => {}
            }
        }

        let Some(rx) = self.backup_rx.as_ref() else {
            return;
        };
        let msg = match rx.try_recv() {
            Ok(m) => m,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.backup_rx = None;
                self.backup_busy = false;
                return;
            }
        };
        self.backup_rx = None;
        self.backup_busy = false;
        match msg {
            BackupMsg::BackedUp {
                auto_triggered,
                result: Ok(backup::BackupRunResult::SkippedUnchanged),
            } => {
                if !auto_triggered {
                    self.toast(ctx, i18n::t("配置无变化，无需重复备份", "No changes to back up"), true);
                }
            }
            BackupMsg::BackedUp {
                auto_triggered,
                result: Ok(backup::BackupRunResult::Conflict(meta)),
            } => {
                let dev = if meta.device_name.is_empty() {
                    "其他设备"
                } else {
                    meta.device_name.as_str()
                };
                let warn = format!(
                    "检测到云端备份冲突：{} 已有更新版本 v{}（来自 {dev}，{} 个网络），已暂停覆盖",
                    meta.channel.label(),
                    meta.revision,
                    meta.instance_count
                );
                self.backup_conflict = Some(meta);
                self.backup_status = Some((warn.clone(), false));
                if !auto_triggered || self.tab == Tab::Settings {
                    self.toast(ctx, warn, false);
                } else {
                    self.toast(ctx, "自动备份检测到云端新版本，请前往设置处理冲突", false);
                }
            }
            BackupMsg::BackedUp {
                auto_triggered,
                result: Ok(backup::BackupRunResult::Done(out)),
            } => {
                self.backup_conflict = None;
                if let Some(id) = out.new_gist_id {
                    self.backup_cfg.gist_id = id;
                }
                let summary = if out.failed.is_empty() {
                    format!(
                        "已加密备份 v{}（{} 个网络）到：{}",
                        out.revision,
                        out.instance_count,
                        out.succeeded.join("、")
                    )
                } else {
                    let errs: Vec<String> = out
                        .failed
                        .iter()
                        .map(|(ch, e)| format!("{ch}（{e}）"))
                        .collect();
                    if out.succeeded.is_empty() {
                        format!("备份失败：{}", errs.join("；"))
                    } else {
                        format!(
                            "部分成功（{}），失败：{}",
                            out.succeeded.join("、"),
                            errs.join("；")
                        )
                    }
                };
                let all_ok = out.failed.is_empty();
                if !out.succeeded.is_empty() {
                    self.backup_cfg.last_backup_at = out.timestamp;
                    self.backup_cfg.last_backup_summary = summary.clone();
                    self.backup_cfg.last_synced_revision = out.revision;
                    self.backup_cfg.last_synced_hash = out.content_hash;
                    self.backup_cfg.last_synced_device = out.device_name;
                }
                backup::save_config(&self.backup_cfg);
                self.backup_status = Some((summary.clone(), all_ok));
                if !auto_triggered || !all_ok {
                    self.toast(ctx, summary, all_ok);
                } else {
                    self.toast(ctx, format!("已自动加密备份 v{}", out.revision), true);
                }
            }
            BackupMsg::BackedUp {
                auto_triggered,
                result: Err(e),
            } => {
                self.backup_status = Some((e.clone(), false));
                if !auto_triggered {
                    self.toast(ctx, e, false);
                }
            }
            BackupMsg::Restored {
                channel,
                replace,
                then_backup,
                result,
            } => match result {
                Ok((payload, env)) => {
                    self.apply_restored_instances(ctx, channel, payload, env, replace);
                    if then_backup {
                        self.auto_backup_due = Some(Instant::now() + Duration::from_secs(2));
                    }
                }
                Err(e) => {
                    self.backup_status = Some((e.clone(), false));
                    self.toast(ctx, e, false);
                }
            },
            BackupMsg::DeviceCode(_) | BackupMsg::DeviceToken(_) => {}
        }
    }

    fn apply_restored_instances(
        &mut self,
        ctx: &egui::Context,
        channel: backup::Channel,
        payload: backup::VaultPayload,
        env: backup::VaultEnvelope,
        replace: bool,
    ) {
        if payload.instances.is_empty() {
            let msg = format!("{} 中的备份不包含任何网络实例", channel.label());
            self.backup_status = Some((msg.clone(), false));
            self.toast(ctx, msg, false);
            return;
        }

        // Before a destructive replace, seal a local emergency snapshot so
        // nothing can be lost accidentally.
        if replace && !self.instances.is_empty() {
            let current_items: Vec<backup::BackupInstance> = self
                .instances
                .iter()
                .map(backup::BackupInstance::from)
                .collect();
            if let Ok((vault, _)) = backup::seal_vault(
                &current_items,
                &self.backup_cfg.passphrase,
                self.backup_cfg.last_synced_revision,
            ) {
                let _ = backup::write_local_file(
                    &backup::emergency_snapshot_path().to_string_lossy(),
                    &vault,
                );
            }
        }

        let mut used_ports: std::collections::HashSet<u16> =
            self.instances.iter().map(|i| i.rpc_port).collect();
        let mut alloc_port = |preferred: u16| -> u16 {
            if preferred > 0 && !used_ports.contains(&preferred) {
                used_ports.insert(preferred);
                return preferred;
            }
            for p in 15888..=16887 {
                if !used_ports.contains(&p) {
                    used_ports.insert(p);
                    return p;
                }
            }
            preferred.max(15888)
        };

        let mut kept_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut created = 0usize;
        let mut updated = 0usize;

        for item in &payload.instances {
            // Match by name (or non-empty legacy id) while keeping each device's
            // own instance_id and hostname to avoid Mesh node collisions.
            let existing = self
                .instances
                .iter()
                .find(|i| i.name == item.name || (!item.id.is_empty() && i.id == item.id))
                .cloned();
            let is_web = item
                .config_server
                .as_deref()
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false);
            if let Some(ex) = existing {
                kept_ids.insert(ex.id.clone());
                let restored_toml = if is_web {
                    String::new()
                } else {
                    let local_host = backup::extract_hostname(&ex.config_toml);
                    backup::apply_local_identity(
                        &item.config_toml,
                        &ex.id,
                        local_host.as_deref(),
                    )
                };
                let sync_payload = json!({
                    "instance_id": ex.id,
                    "name": item.name,
                    "config_toml": restored_toml,
                    "rpc_port": ex.rpc_port,
                    "auto_start": item.auto_start,
                    "desired_state": ex.desired,
                    "remote_manage_enabled": item.remote_manage,
                    "rpc_whitelist_cidrs": item.whitelist,
                    "console_log_level": item.console_log_level,
                    "config_server": item.config_server,
                    "machine_id": ex.machine_id,
                });
                let _ = self.actions.send(service::Action::Sync {
                    payload: sync_payload,
                    label: "恢复配置".to_owned(),
                });
                updated += 1;
            } else {
                // Always generate a fresh per-device UUID and leave hostname empty
                // so EasyTier picks up this machine's local hostname automatically.
                let id = uuid::Uuid::new_v4().to_string();
                kept_ids.insert(id.clone());
                let rpc_port = alloc_port(item.rpc_port);
                let restored_toml = if is_web {
                    String::new()
                } else {
                    backup::apply_local_identity(&item.config_toml, &id, None)
                };
                let create_payload = json!({
                    "instance_id": id,
                    "name": item.name,
                    "config_toml": restored_toml,
                    "rpc_port": rpc_port,
                    "auto_start": item.auto_start,
                    "desired_state": "stopped",
                    "remote_manage_enabled": item.remote_manage,
                    "rpc_whitelist_cidrs": item.whitelist,
                    "console_log_level": item.console_log_level,
                    "config_server": item.config_server,
                    "machine_id": if is_web { Some(id.clone()) } else { None },
                });
                let _ = self.actions.send(service::Action::Create { payload: create_payload });
                created += 1;
            }
        }

        let mut removed = 0usize;
        if replace {
            for ex in &self.instances {
                if !kept_ids.contains(&ex.id) {
                    let _ = self.actions.send(service::Action::Remove { id: ex.id.clone() });
                    removed += 1;
                }
            }
        }

        if env.revision > self.backup_cfg.last_synced_revision {
            self.backup_cfg.last_synced_revision = env.revision;
        }
        if !env.content_hash.is_empty() {
            self.backup_cfg.last_synced_hash = env.content_hash;
        }
        if !env.device_name.is_empty() {
            self.backup_cfg.last_synced_device = env.device_name;
        }
        backup::save_config(&self.backup_cfg);

        let _ = self.actions.send(service::Action::Refresh);
        let msg = if replace {
            format!(
                "已从 {} 覆盖恢复（v{}）：新增 {created}、更新 {updated}、移除 {removed} 个网络",
                channel.label(),
                env.revision
            )
        } else {
            format!(
                "已从 {} 合并恢复（v{}）：新增 {created}、更新 {updated} 个网络",
                channel.label(),
                env.revision
            )
        };
        self.backup_status = Some((msg.clone(), true));
        self.toast(ctx, msg, true);
    }

    fn poll_update(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.update_rx.take() else {
            return;
        };
        let mut finished = false;
        while let Ok(msg) = rx.try_recv() {
            match msg {
                UpdateMsg::Checked(result) => {
                    finished = true;
                    self.update_phase = UpdatePhase::Idle;
                    let manual = self.update_manual;
                    match result {
                        Ok(Some(offer)) => {
                            self.update_error = None;
                            let key = offer.skip_key();
                            let skipped = self.update_skipped.as_deref() == Some(key.as_str())
                                || self.update_skipped.as_deref() == Some(offer.version.as_str());
                            let changed = self
                                .update_offer
                                .as_ref()
                                .map(|old| old.skip_key() != key)
                                .unwrap_or(true);
                            self.update_offer = Some(offer);
                            // Auto checks stay quiet for a skipped version and
                            // do not re-open the dialog for one already shown.
                            if manual || (!skipped && changed) {
                                self.update_dialog = true;
                            }
                        }
                        Ok(None) => {
                            self.update_error = None;
                            if manual {
                                self.toast(ctx, "当前已是最新版本", true);
                            }
                        }
                        Err(e) => {
                            self.update_error = Some(e.clone());
                            if manual {
                                self.toast(ctx, e, false);
                            }
                        }
                    }
                }
                UpdateMsg::Progress(done, total) => {
                    self.update_progress = (done, total);
                }
                UpdateMsg::Downloaded(result) => {
                    finished = true;
                    match result {
                        Ok(path) => {
                            self.update_file = Some(path);
                            self.update_phase = UpdatePhase::Ready;
                            self.update_error = None;
                            self.toast(ctx, "更新包已下载并校验完成", true);
                        }
                        Err(e) => {
                            self.update_phase = UpdatePhase::Idle;
                            self.update_error = Some(e.clone());
                            self.toast(ctx, e, false);
                        }
                    }
                }
            }
        }
        if !finished {
            self.update_rx = Some(rx);
        }
    }

    fn status_tab(&mut self, ui: &mut egui::Ui) {
        let w = ui.available_width();
        let p = ui.painter().clone();

        if let Some(err) = self.service_error.clone() {
            self.empty_state(ui, &p, "后台服务不可用", &err, Some("启动后台服务"));
            return;
        }
        if self.active_instance().is_none() {
            if !self.service_running && self.service_error.is_none() {
                self.empty_state(
                    ui,
                    &p,
                    i18n::t("正在读取后台服务", "Connecting to background service"),
                    i18n::t("首次连接服务需要一到两秒", "Initial connection takes a moment"),
                    None,
                );
            } else {
                card_frame().show(ui, |ui| {
                    ui.label(
                        RichText::new(i18n::t("没有可用的网络实例", "No networks configured"))
                            .font(bold_font(FONT_LG))
                            .color(TEXT()),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(i18n::t(
                            "你可以新建第一个虚拟网络，或直接前往全局设置从加密备份恢复已有网络",
                            "Create a new virtual network, or open Settings to restore from an encrypted backup.",
                        ))
                        .size(FONT_SM)
                        .color(MUTED()),
                    );
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if kit::button(
                            ui,
                            kit::Btn::new(i18n::t("新建网络", "New Network")).kind(kit::BtnKind::Primary),
                        )
                        .clicked()
                        {
                            self.open_new_dialog();
                        }
                        if kit::button(
                            ui,
                            kit::Btn::new(i18n::t("前往设置恢复备份", "Restore from Backup")),
                        )
                        .clicked()
                        {
                            self.tab = Tab::Settings;
                        }
                    });
                });
            }
            return;
        }

        let name = self.active_name();
        let running = self.active_running();
        let (status, _) = self.status_text();
        let observed = self
            .active_instance()
            .map(|i| i.observed.clone())
            .unwrap_or_default();
        let time = ui.input(|i| i.time);
        let status_col = kit::status_color(&observed);
        let ip_clean = self.display_ip();
        let node_version = self.node.as_ref().map(|n| n.version.clone()).unwrap_or_default();
        let ctx = ui.ctx().clone();

        // Modern Hero Status Card
        let (hero, _) = ui.allocate_exact_size(Vec2::new(w, 96.0), Sense::hover());
        if running || observed == "failed" || matches!(observed.as_str(), "starting" | "stopping") {
            accent_card(&p, hero, status_col);
        } else {
            card(&p, hero);
        }

        // Left: Status orb + title + live info + mode pills
        let orb_center = Pos2::new(hero.left() + 34.0, hero.center().y);
        p.circle_filled(orb_center, 18.0, status_col.gamma_multiply(if is_light() { 0.14 } else { 0.18 }));
        kit::status_dot(&p, orb_center, 5.5, &observed, time);

        let text_x = hero.left() + 66.0;
        txt_bold(&p, Pos2::new(text_x, hero.top() + 18.0), Align2::LEFT_TOP, &name, FONT_XL, TEXT());
        let line = if running {
            let extra = if node_version.is_empty() {
                String::new()
            } else {
                format!(" · {} {node_version}", i18n::t("内核", "Core"))
            };
            if i18n::is_en() {
                format!("{status} · {} peers online{extra}", self.peers.len())
            } else {
                format!("{status} · {} 台设备在线{extra}", self.peers.len())
            }
        } else {
            format!(
                "{status} · {}",
                i18n::t(
                    "启动网络后即可加入 EasyTier 虚拟局域网",
                    "Start network to join the EasyTier virtual LAN"
                )
            )
        };
        txt(&p, Pos2::new(text_x, hero.top() + 45.0), Align2::LEFT_TOP, line, FONT_SM, MUTED());

        let dhcp_label = if self.config.dhcp {
            i18n::t("DHCP 自动分配", "DHCP Auto")
        } else {
            i18n::t("固定虚拟地址", "Static IPv4")
        };
        let mut px = text_x;
        px += pill(
            &p,
            Pos2::new(px, hero.bottom() - 28.0),
            20.0,
            dhcp_label,
            if self.config.dhcp { OK() } else { WARN() },
            if self.config.dhcp { OK() } else { WARN() }.gamma_multiply(0.14),
        ) + 6.0;
        let _ = pill(
            &p,
            Pos2::new(px, hero.bottom() - 28.0),
            20.0,
            i18n::t("TUN 模式", "TUN Mode"),
            RX(),
            RX().gamma_multiply(0.14),
        );

        // Right: Interactive Virtual IPv4 Copy Box
        let ip_display = if ip_clean.is_empty() { "—".to_owned() } else { ip_clean.clone() };
        let ip_box_w = (text_w(&ip_display, FONT_LG) + 64.0).max(176.0).min(240.0);
        let ip_box = Rect::from_min_size(
            Pos2::new(hero.right() - ip_box_w - 18.0, hero.center().y - 29.0),
            Vec2::new(ip_box_w, 58.0),
        );
        let ip_sense = if ip_clean.is_empty() { Sense::hover() } else { Sense::click() };
        let ip_resp = ui.interact(ip_box, egui::Id::new("copy-ip-hero"), ip_sense).on_hover_text(
            if ip_clean.is_empty() {
                i18n::t("启动网络后显示虚拟 IP", "Virtual IP appears after starting")
            } else {
                i18n::t("点击复制本机虚拟 IPv4", "Click to copy local virtual IPv4")
            },
        );
        let ip_hovered = ip_resp.hovered() && !ip_clean.is_empty();
        if ip_hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        p.rect_filled(
            ip_box,
            CornerRadius::same(RADIUS),
            if ip_hovered { CARD_HI() } else if is_light() { BG() } else { INPUT() },
        );
        p.rect_stroke(
            ip_box,
            CornerRadius::same(RADIUS),
            Stroke::new(1.0, if ip_hovered { ACCENT().gamma_multiply(0.75) } else { BORDER() }),
            StrokeKind::Inside,
        );
        txt(&p, Pos2::new(ip_box.left() + 12.0, ip_box.top() + 9.0), Align2::LEFT_TOP, i18n::t("本机虚拟 IPv4", "Local Virtual IPv4"), FONT_XS, DIM());
        mono(&p, Pos2::new(ip_box.left() + 12.0, ip_box.bottom() - 9.0), Align2::LEFT_BOTTOM, &ip_display, FONT_LG, if ip_clean.is_empty() { DIM() } else { TEXT() });
        if !ip_clean.is_empty() {
            let copy_r = Rect::from_center_size(Pos2::new(ip_box.right() - 18.0, ip_box.center().y), Vec2::splat(15.0));
            icons::draw(&p, icons::Icon::Copy, copy_r, if ip_hovered { ACCENT() } else { MUTED() });
        }
        if ip_resp.clicked() && !ip_clean.is_empty() {
            self.copy_ip(&ctx);
        }

        ui.add_space(12.0);
        let gap = GAP;
        let cw = (w - gap * 2.0) / 3.0;
        let (mrow, _) = ui.allocate_exact_size(Vec2::new(w, 88.0), Sense::hover());
        let cards: [(&str, String, String, icons::Icon, Color32); 3] = [
            (
                i18n::t("本机虚拟地址", "Virtual IPv4"),
                if ip_clean.is_empty() { "—".to_owned() } else { ip_clean.clone() },
                if ip_clean.is_empty() { i18n::t("等待分配", "Waiting").to_owned() } else { i18n::t("点击复制地址", "Click to copy").to_owned() },
                icons::Icon::Network,
                ACCENT(),
            ),
            (
                i18n::t("组网成员", "Peers"),
                if running { self.peers.len().to_string() } else { "—".to_owned() },
                if running { i18n::t("在线节点", "Online nodes").to_owned() } else { i18n::t("未运行", "Stopped").to_owned() },
                icons::Icon::Users,
                OK(),
            ),
            (
                i18n::t("路由条目", "Routes"),
                if running { self.routes.len().to_string() } else { "—".to_owned() },
                if running { i18n::t("已知网段", "Known routes").to_owned() } else { i18n::t("未运行", "Stopped").to_owned() },
                icons::Icon::Route,
                RX(),
            ),
        ];
        for (i, (title, value, sub, icon, accent)) in cards.iter().enumerate() {
            let r = Rect::from_min_size(Pos2::new(mrow.left() + i as f32 * (cw + gap), mrow.top()), Vec2::new(cw, 88.0));
            card(&p, r);
            // Tinted icon badge at top-right
            let badge = Rect::from_min_size(Pos2::new(r.right() - 42.0, r.top() + 14.0), Vec2::splat(28.0));
            p.rect_filled(badge, CornerRadius::same(8), accent.gamma_multiply(if is_light() { 0.12 } else { 0.16 }));
            icons::draw(&p, *icon, Rect::from_center_size(badge.center(), Vec2::splat(15.0)), *accent);

            txt(&p, Pos2::new(r.left() + 16.0, r.top() + 14.0), Align2::LEFT_TOP, *title, FONT_SM, MUTED());
            txt_bold(&p, Pos2::new(r.left() + 16.0, r.top() + 36.0), Align2::LEFT_TOP, value, FONT_XL, TEXT());
            txt(&p, Pos2::new(r.left() + 16.0, r.bottom() - 12.0), Align2::LEFT_BOTTOM, sub, FONT_XS, DIM());
            if i == 0 {
                let resp = ui.interact(r, egui::Id::new("copy-ip"), Sense::click());
                let resp = resp.on_hover_text(if ip_clean.is_empty() {
                    i18n::t("启动网络后显示虚拟 IP", "Virtual IP appears after starting")
                } else {
                    i18n::t("点击复制虚拟 IP", "Click to copy virtual IP")
                });
                if resp.hovered() && !ip_clean.is_empty() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    p.rect_stroke(r, CornerRadius::same(RADIUS_LG), Stroke::new(1.0, ACCENT().gamma_multiply(0.7)), StrokeKind::Inside);
                }
                if resp.clicked() {
                    self.copy_ip(&ctx);
                }
            }
        }

        ui.add_space(18.0);
        let (shead, _) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::hover());
        let peers_heading = i18n::t("组网成员", "Network Peers");
        txt_bold(&p, Pos2::new(shead.left(), shead.center().y), Align2::LEFT_CENTER, peers_heading, FONT_LG, TEXT());
        let n_label = format!("{}", self.visible_peers().len());
        let nx = shead.left() + text_w(peers_heading, FONT_LG) + 8.0;
        let nw = text_w(&n_label, FONT_SM) + 12.0;
        p.rect_filled(Rect::from_min_size(Pos2::new(nx, shead.center().y - 9.0), Vec2::new(nw, 18.0)), CornerRadius::same(9), CARD_HI());
        txt(&p, Pos2::new(nx + nw / 2.0, shead.center().y), Align2::CENTER_CENTER, &n_label, FONT_SM, MUTED());

        let box_w = 200.0;
        let box_r = Rect::from_min_size(Pos2::new(shead.right() - box_w, shead.center().y - 14.0), Vec2::new(box_w, 28.0));
        ui.put(box_r, egui::TextEdit::singleline(&mut self.peer_query).hint_text(i18n::t("搜索成员 / IP", "Search peers / IP")));
        self.public_peer_toggle(ui, box_r.left() - 10.0, shead.center().y);
        self.peer_cols_toggle(ui, nx + nw + 10.0, shead.center().y);

        if self.show_peer_cols {
            ui.add_space(6.0);
            self.peer_cols_panel(ui);
        }

        ui.add_space(8.0);
        if !running {
            if let Some(err) = self
                .active_instance()
                .and_then(|i| i.last_error.as_deref())
                .filter(|s| !s.trim().is_empty())
            {
                let err = err.to_owned();
                card_frame().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(format!(
                            "{}{err}",
                            i18n::t("启动失败：", "Start failed: ")
                        ))
                        .size(FONT_BASE)
                        .color(ERR()),
                    );
                });
                ui.add_space(6.0);
            }
            let (row, _) = ui.allocate_exact_size(Vec2::new(w, 46.0), Sense::hover());
            txt(
                &p,
                Pos2::new(row.left() + 14.0, row.center().y),
                Align2::LEFT_CENTER,
                i18n::t("网络未运行，点击右上角「启动网络」后显示成员", "Network is stopped. Click Start in the top bar to view peers."),
                FONT_BASE,
                DIM(),
            );
            return;
        }

        if let Some(err) = &self.status_error {
            let (row, _) = ui.allocate_exact_size(Vec2::new(w, 46.0), Sense::hover());
            txt(
                &p,
                Pos2::new(row.left() + 14.0, row.center().y),
                Align2::LEFT_CENTER,
                format!("{}{err}", i18n::t("内核数据暂不可用：", "Core data unavailable: ")),
                FONT_BASE,
                WARN(),
            );
        }

        self.peer_table(ui, "status");
    }

    fn visible_peers(&self) -> Vec<usize> {
        let q = self.peer_query.trim().to_lowercase();
        self.peers
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                (self.show_public_peers || !is_public_peer(p))
                    && (q.is_empty()
                        || p.hostname.to_lowercase().contains(&q)
                        || p.ip.contains(&q)
                        || p.id.to_lowercase().contains(&q))
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// Visible columns with (column, x offset, slot width) inside a table of
    /// this width. Columns get their minimum readable width first; leftover
    /// space is handed out by weight. When even the minimums overflow, the
    /// slots keep their width and `scroll_x` slides the whole row instead.
    fn peer_col_layout(&self, width: f32, scroll_x: f32) -> Vec<(PeerCol, f32, f32)> {
        let usable = (width - 28.0).max(40.0);
        let min_total: f32 = self.peer_cols.iter().map(|c| c.min_width()).sum();
        let extra = (usable - min_total).max(0.0);
        let weight_total: f32 = self.peer_cols.iter().map(|c| c.weight()).sum::<f32>().max(0.1);
        let offset = scroll_x.clamp(0.0, (min_total - usable).max(0.0));
        let mut x = 14.0 - offset;
        self.peer_cols
            .iter()
            .map(|&col| {
                let cw = col.min_width() + extra * col.weight() / weight_total;
                let entry = (col, x, cw);
                x += cw;
                entry
            })
            .collect()
    }

    fn peer_table_header(&self, p: &egui::Painter, rect: Rect, scroll_x: f32) {
        let header_bg = if is_light() { CARD_HI() } else { INPUT().gamma_multiply(0.65) };
        p.rect_filled(
            rect,
            CornerRadius {
                nw: RADIUS_LG.saturating_sub(1),
                ne: RADIUS_LG.saturating_sub(1),
                sw: 0,
                se: 0,
            },
            header_bg,
        );
        for (col, x, _) in self.peer_col_layout(rect.width(), scroll_x) {
            txt_bold(
                p,
                Pos2::new(rect.left() + x, rect.center().y),
                Align2::LEFT_CENTER,
                col.label(),
                FONT_XS,
                MUTED(),
            );
        }
        p.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, BORDER()));
    }

    fn peer_cells(&self, p: &egui::Painter, row: Rect, peer: &service::Peer, scroll_x: f32) {
        let route = if peer.hostname.is_empty() {
            None
        } else {
            self.routes.iter().find(|r| r.hostname == peer.hostname)
        };
        for (col, x, cw) in self.peer_col_layout(row.width(), scroll_x) {
            let pos = row.left() + x;
            let cy = row.center().y;
            // Keep a wider gutter so neighbouring cells never read as one run.
            let max_chars = (((cw - 10.0) / 7.0) as usize).max(4);
            match col {
                PeerCol::Hostname => {
                    let name = if peer.hostname.is_empty() {
                        if peer.ip.is_empty() {
                            peer.id.clone()
                        } else {
                            peer.ip.clone()
                        }
                    } else {
                        short_peer_name(&peer.hostname).to_owned()
                    };
                    let (_, route_color) = route_badge(&peer.cost);
                    let accent = if peer.cost == "local" || peer.cost == "0" {
                        ACCENT()
                    } else {
                        route_color
                    };
                    let av = Pos2::new(pos + 12.0, cy);
                    p.circle_filled(av, 13.0, accent.gamma_multiply(if is_light() { 0.13 } else { 0.18 }));
                    let initial = name.chars().next().map(|c| c.to_string()).unwrap_or_else(|| "?".to_owned());
                    txt_bold(p, av, Align2::CENTER_CENTER, &initial, FONT_BASE, accent);
                    let name_chars = (((cw - 34.0) / 7.5) as usize).max(5);
                    txt_bold(p, Pos2::new(pos + 32.0, cy), Align2::LEFT_CENTER, truncate(&name, name_chars), FONT_BODY, TEXT());
                }
                PeerCol::Ipv4 => mono(p, Pos2::new(pos, cy), Align2::LEFT_CENTER, truncate(if peer.ip.is_empty() { "—" } else { &peer.ip }, max_chars), FONT_BASE, MUTED()),
                PeerCol::Cidr => mono(p, Pos2::new(pos, cy), Align2::LEFT_CENTER, truncate(if peer.cidr.is_empty() { "—" } else { &peer.cidr }, max_chars), FONT_SM, DIM()),
                PeerCol::Cost => {
                    let (label, color) = route_badge(&peer.cost);
                    pill(p, Pos2::new(pos, cy - 10.0), 20.0, label, color, color.gamma_multiply(0.16));
                }
                PeerCol::Proto => txt(p, Pos2::new(pos, cy), Align2::LEFT_CENTER, truncate(if peer.tunnel.is_empty() { "—" } else { &peer.tunnel }, max_chars), FONT_SM, MUTED()),
                PeerCol::Latency => {
                    let is_local = peer.cost == "local" || peer.cost == "0";
                    let (latency, has_val) = if is_local {
                        ("0 ms".to_owned(), true)
                    } else if peer.latency > 0.0 {
                        (format!("{:.0} ms", peer.latency), true)
                    } else {
                        ("—".to_owned(), false)
                    };
                    let lcol = if has_val { lat_color(peer.latency as u32) } else { DIM() };
                    if has_val {
                        p.circle_filled(Pos2::new(pos + 3.5, cy), 3.0, lcol);
                        mono(p, Pos2::new(pos + 11.0, cy), Align2::LEFT_CENTER, latency, FONT_SM, lcol);
                    } else {
                        mono(p, Pos2::new(pos, cy), Align2::LEFT_CENTER, latency, FONT_SM, lcol);
                    }
                }
                PeerCol::Loss => txt(p, Pos2::new(pos, cy), Align2::LEFT_CENTER, format!("{:.1}%", peer.loss), FONT_SM, if peer.loss > 1.0 { WARN() } else { MUTED() }),
                PeerCol::Tx => txt(p, Pos2::new(pos, cy), Align2::LEFT_CENTER, format!("↑ {}", service::format_bytes(peer.tx)), FONT_SM, MUTED()),
                PeerCol::Rx => txt(p, Pos2::new(pos, cy), Align2::LEFT_CENTER, format!("↓ {}", service::format_bytes(peer.rx)), FONT_SM, MUTED()),
                PeerCol::Nat => txt(p, Pos2::new(pos, cy), Align2::LEFT_CENTER, truncate(if peer.nat_type.is_empty() { "—" } else { &peer.nat_type }, max_chars), FONT_SM, MUTED()),
                PeerCol::Version => txt(p, Pos2::new(pos, cy), Align2::LEFT_CENTER, truncate(if peer.version.is_empty() { "—" } else { &peer.version }, max_chars), FONT_SM, DIM()),
                PeerCol::NodeId => mono(p, Pos2::new(pos, cy), Align2::LEFT_CENTER, truncate(if peer.id.is_empty() { "—" } else { &peer.id }, max_chars), FONT_SM, DIM()),
                PeerCol::Relay => {
                    let (label, color) = match route {
                        Some(r) if r.hops > 1.0 && !r.next_hop.is_empty() => {
                            (truncate(&r.next_hop, max_chars), WARN())
                        }
                        Some(_) => ("—".to_owned(), DIM()),
                        None => ("—".to_owned(), DIM()),
                    };
                    txt(p, Pos2::new(pos, cy), Align2::LEFT_CENTER, label, FONT_SM, color);
                }
                PeerCol::Routes => {
                    let label = route
                        .map(|r| r.proxy_cidrs.join(", "))
                        .filter(|s| !s.is_empty())
                        .map(|s| truncate(&s, max_chars))
                        .unwrap_or_else(|| "—".to_owned());
                    txt(p, Pos2::new(pos, cy), Align2::LEFT_CENTER, label, FONT_SM, DIM());
                }
            }
        }
    }

    /// Member table with a fixed header, its own vertical scroll for the rows,
    /// and — when the columns cannot all fit — a horizontal scrollbar pinned to
    /// the bottom of the table viewport, like the old client's table.
    fn peer_table(&mut self, ui: &mut egui::Ui, id_salt: &str) {
        let w = ui.available_width();
        let region_h = (ui.available_height() - 6.0).max(140.0);
        let (region, _) = ui.allocate_exact_size(Vec2::new(w, region_h), Sense::hover());
        card(ui.painter(), region);
        let inner = region.shrink(1.0);
        let header = Rect::from_min_size(inner.min, Vec2::new(inner.width(), 30.0));
        let usable = (inner.width() - 28.0).max(40.0);
        let min_total: f32 = self.peer_cols.iter().map(|c| c.min_width()).sum();
        let need_bar = min_total > usable + 0.5;
        let bar_h = if need_bar { 14.0 } else { 0.0 };
        let bar = Rect::from_min_max(
            Pos2::new(inner.left(), inner.bottom() - bar_h),
            Pos2::new(inner.right(), inner.bottom()),
        );
        let list = Rect::from_min_max(
            Pos2::new(inner.left(), header.bottom()),
            Pos2::new(inner.right(), bar.top()),
        );

        // Shift+wheel and trackpad horizontal swipes slide the row sideways;
        // plain wheel keeps scrolling the members vertically.
        if need_bar {
            if let Some(pos) = ui.input(|i| i.pointer.hover_pos()) {
                if list.contains(pos) {
                    let mut dx = 0.0;
                    ui.input_mut(|i| {
                        for ev in &mut i.events {
                            if let egui::Event::MouseWheel { delta, modifiers, .. } = ev {
                                if delta.x != 0.0 {
                                    dx += delta.x;
                                    delta.x = 0.0;
                                }
                                if modifiers.shift && delta.y != 0.0 {
                                    dx -= delta.y;
                                    delta.y = 0.0;
                                }
                            }
                        }
                    });
                    self.peer_scroll_x += dx;
                }
            }
        }
        let max_off = (min_total - usable).max(0.0);
        self.peer_scroll_x = self.peer_scroll_x.clamp(0.0, max_off);
        let off = self.peer_scroll_x;

        self.peer_table_header(&ui.painter().with_clip_rect(header), header, off);

        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(list)
                .layout(egui::Layout::top_down(egui::Align::Min)),
            |ui| {
                egui::ScrollArea::vertical()
                    .id_salt(("peer-rows", id_salt))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_width(list.width());
                        self.peer_rows(ui, off);
                    });
            },
        );

        if need_bar {
            self.peer_hbar(ui, bar, usable, min_total);
        }
    }

    fn peer_rows(&mut self, ui: &mut egui::Ui, scroll_x: f32) {
        let w = ui.available_width();
        let p = ui.painter().clone();
        let idxs = self.visible_peers();
        let shown = idxs.len();
        let peers = self.peers.clone();
        for i in idxs {
            let peer = &peers[i];
            let (row, resp) = ui.allocate_exact_size(Vec2::new(w, 44.0), Sense::click());
            if resp.hovered() {
                p.rect_filled(row, CornerRadius::ZERO, HOVER_WEAK().gamma_multiply(0.55));
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            self.peer_cells(&p, row, peer, scroll_x);
            p.hline(row.x_range(), row.bottom() - 0.5, Stroke::new(1.0, line_soft()));
            if resp.clicked() {
                self.selected_peer = Some(i);
                if !peer.ip.is_empty() && !is_public_peer(peer) {
                    let ip = peer.ip.split('/').next().unwrap_or("").trim().to_owned();
                    if !ip.is_empty() {
                        let ctx = ui.ctx().clone();
                        self.open_remote_dialog(&ctx, ip);
                    }
                }
            }
            if !peer.hostname.is_empty()
                && (peer.hostname.chars().count() > 16
                    || peer.tunnel.chars().count() > 9
                    || peer.version.chars().count() > 9)
            {
                resp.on_hover_text(format!(
                    "成员：{}\nID：et-{}\n虚拟 IPv4：{}\n隧道：{}\n版本：{}\nNAT：{}",
                    peer.hostname,
                    peer.id,
                    if peer.ip.is_empty() { "—" } else { &peer.ip },
                    if peer.tunnel.is_empty() { "—" } else { &peer.tunnel },
                    peer.version,
                    if peer.nat_type.is_empty() { "—" } else { &peer.nat_type },
                ));
            }
        }

        if self.status_error.is_none() && (self.peers.is_empty() || shown == 0) {
            let (row, _) = ui.allocate_exact_size(Vec2::new(w, 46.0), Sense::hover());
            let message = if self.peers.is_empty() {
                "等待内核返回成员数据…"
            } else if !self.show_public_peers {
                "仅剩公共节点（已隐藏），点击右侧「显示公共节点」查看"
            } else {
                "当前筛选条件下没有成员"
            };
            txt(&p, Pos2::new(row.left() + 14.0, row.center().y), Align2::LEFT_CENTER, message, FONT_BASE, DIM());
        }
    }

    fn peer_hbar(&mut self, ui: &mut egui::Ui, rect: Rect, usable: f32, min_total: f32) {
        let max_off = (min_total - usable).max(1.0);
        let track = Rect::from_center_size(
            rect.center(),
            Vec2::new((rect.width() - 28.0).max(1.0), 6.0),
        );
        let resp = ui.interact(rect, egui::Id::new("peer-hbar"), Sense::click_and_drag());
        let thumb_w = (track.width() * (usable / min_total)).clamp(36.0, track.width());
        let span = (track.width() - thumb_w).max(1.0);
        if resp.clicked() || resp.dragged() {
            if let Some(px) = resp.interact_pointer_pos() {
                let t = ((px.x - track.left() - thumb_w * 0.5) / span).clamp(0.0, 1.0);
                self.peer_scroll_x = t * max_off;
            }
        }
        if resp.hovered() {
            ui.ctx().set_cursor_icon(if resp.dragged() {
                egui::CursorIcon::Grabbing
            } else {
                egui::CursorIcon::Grab
            });
        }
        let p = ui.painter();
        p.rect_filled(track, CornerRadius::same(3), tint(12));
        let tx = track.left() + (self.peer_scroll_x / max_off).clamp(0.0, 1.0) * span;
        let thumb = Rect::from_min_size(Pos2::new(tx, track.top()), Vec2::new(thumb_w, track.height()));
        let alpha = if resp.hovered() || resp.dragged() { 55 } else { 34 };
        p.rect_filled(thumb, CornerRadius::same(3), tint(alpha));
    }

    fn peer_cols_toggle(&mut self, ui: &mut egui::Ui, left_x: f32, center_y: f32) {
        let label = if self.show_peer_cols {
            i18n::t("收起列设置", "Hide Columns")
        } else {
            i18n::t("显示设置", "Columns")
        };
        let tw = text_w(label, FONT_SM) + 12.0;
        let r = Rect::from_min_size(Pos2::new(left_x, center_y - 12.0), Vec2::new(tw, 24.0));
        let resp = ui.put(
            r,
            egui::Button::new(RichText::new(label).size(FONT_SM).color(DIM())).frame(false),
        );
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() {
            self.show_peer_cols = !self.show_peer_cols;
        }
    }

    fn peer_cols_panel(&mut self, ui: &mut egui::Ui) {
        let mut cols = self.peer_cols.clone();
        let mut removed_last = false;
        egui::Frame::new()
            .fill(tint(6))
            .stroke(Stroke::new(1.0, tint(14)))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(i18n::t("数据列", "Columns")).size(FONT_SM).color(DIM()));
                ui.add_space(6.0);
                egui::Grid::new("peer-cols-grid")
                    .num_columns(5)
                    .spacing(Vec2::new(28.0, 10.0))
                    .show(ui, |ui| {
                        for (i, col) in PeerCol::ALL.into_iter().enumerate() {
                            let mut on = cols.contains(&col);
                            if ui
                                .checkbox(&mut on, RichText::new(col.label()).size(FONT_BASE))
                                .changed()
                            {
                                if on {
                                    cols.push(col);
                                } else if cols.len() > 1 {
                                    cols.retain(|c| *c != col);
                                } else {
                                    removed_last = true;
                                }
                            }
                            if (i + 1) % 5 == 0 {
                                ui.end_row();
                            }
                        }
                    });
            });
        if removed_last {
            self.toast(ui.ctx(), "至少保留一列", false);
        }
        let ordered: Vec<PeerCol> = PeerCol::ALL.into_iter().filter(|c| cols.contains(c)).collect();
        if !ordered.is_empty() && ordered != self.peer_cols {
            self.peer_cols = ordered;
            let keys: Vec<String> = self.peer_cols.iter().map(|c| c.key().to_owned()).collect();
            settings::write_peer_cols(&keys);
        }
        ui.add_space(8.0);
    }

    fn public_peer_toggle(&mut self, ui: &mut egui::Ui, right_x: f32, center_y: f32) {
        let n = self.peers.iter().filter(|p| is_public_peer(p)).count();
        if n == 0 {
            return;
        }
        let label = if self.show_public_peers {
            format!("{} ({n})", i18n::t("隐藏公共节点", "Hide Public"))
        } else {
            format!("{} ({n})", i18n::t("显示公共节点", "Show Public"))
        };
        let tw = text_w(&label, FONT_SM) + 14.0;
        let r = Rect::from_min_size(Pos2::new(right_x - tw, center_y - 12.0), Vec2::new(tw, 24.0));
        let resp = ui.put(
            r,
            egui::Button::new(RichText::new(label).size(FONT_SM).color(MUTED())).frame(false),
        );
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked() {
            self.show_public_peers = !self.show_public_peers;
        }
    }

    fn peers_tab(&mut self, ui: &mut egui::Ui) {
        let w = ui.available_width();
        let p = ui.painter().clone();
        let running = self.active_running();

        let (head, _) = ui.allocate_exact_size(Vec2::new(w, 34.0), Sense::hover());
        let peers_title = i18n::t("组网成员", "Network Peers");
        txt_bold(&p, Pos2::new(head.left() + 2.0, head.center().y), Align2::LEFT_CENTER, peers_title, FONT_LG, TEXT());
        let count_label = self.peers.len().to_string();
        let nx = head.left() + 2.0 + text_w(peers_title, FONT_LG) + 8.0;
        let nw = text_w(&count_label, FONT_SM) + 12.0;
        p.rect_filled(Rect::from_min_size(Pos2::new(nx, head.center().y - 9.0), Vec2::new(nw, 18.0)), CornerRadius::same(9), CARD_HI());
        txt(&p, Pos2::new(nx + nw / 2.0, head.center().y), Align2::CENTER_CENTER, &count_label, FONT_SM, MUTED());

        let box_w = 220.0;
        let box_r = Rect::from_min_size(Pos2::new(head.right() - box_w, head.center().y - 14.0), Vec2::new(box_w, 28.0));
        ui.put(box_r, egui::TextEdit::singleline(&mut self.peer_query).hint_text(i18n::t("搜索成员 / IP / 节点 ID", "Search peers / IP / ID")));
        self.public_peer_toggle(ui, box_r.left() - 10.0, head.center().y);
        self.peer_cols_toggle(ui, nx + nw + 10.0, head.center().y);
        let remote_lbl = i18n::t("远程配置", "Remote RPC");
        let remote_w = text_w(remote_lbl, FONT_SM) + 28.0;
        let remote_x = nx + nw + 10.0 + text_w(i18n::t("显示列", "Columns"), FONT_SM) + 34.0;
        let remote_r = Rect::from_min_size(
            Pos2::new(remote_x, head.center().y - CONTROL_H_SM / 2.0),
            Vec2::new(remote_w, CONTROL_H_SM),
        );
        if kit::button_at(
            ui,
            ui.make_persistent_id("peers-remote-rpc"),
            remote_r,
            kit::Btn::new(remote_lbl)
                .kind(kit::BtnKind::Ghost)
                .icon(icons::Icon::Sliders)
                .width(remote_w)
                .height(CONTROL_H_SM)
                .tip(i18n::t(
                    "通过远程 RPC 读取并编辑其他节点的配置（也可直接点击下方成员行）",
                    "Edit a remote peer's config over RPC (or click any peer row below)",
                )),
        )
        .clicked()
        {
            let ctx = ui.ctx().clone();
            self.open_remote_dialog(&ctx, String::new());
        }

        if self.show_peer_cols {
            self.peer_cols_panel(ui);
        }

        ui.add_space(10.0);
        if !running {
            let (row, _) = ui.allocate_exact_size(Vec2::new(w, 46.0), Sense::hover());
            txt(&p, Pos2::new(row.left() + 14.0, row.center().y), Align2::LEFT_CENTER, i18n::t("网络未运行，启动后显示成员与链路详情", "Network stopped. Start to inspect peers and links."), FONT_BASE, DIM());
            return;
        }
        if let Some(err) = &self.status_error {
            let (row, _) = ui.allocate_exact_size(Vec2::new(w, 40.0), Sense::hover());
            txt(&p, Pos2::new(row.left() + 14.0, row.center().y), Align2::LEFT_CENTER, format!("内核数据暂不可用：{err}"), FONT_BASE, WARN());
        }

        self.peer_table(ui, "peers");
    }

    fn routes_tab(&mut self, ui: &mut egui::Ui) {
        let w = ui.available_width();
        let p = ui.painter().clone();
        let running = self.active_running();

        let (head, _) = ui.allocate_exact_size(Vec2::new(w, 34.0), Sense::hover());
        txt_bold(&p, Pos2::new(head.left() + 2.0, head.center().y), Align2::LEFT_CENTER, i18n::t("路由表", "Route Table"), FONT_LG, TEXT());
        let box_w = 240.0;
        let box_r = Rect::from_min_size(Pos2::new(head.right() - box_w, head.center().y - 14.0), Vec2::new(box_w, 28.0));
        ui.put(box_r, egui::TextEdit::singleline(&mut self.route_query).hint_text(i18n::t("搜索网段 / 主机 / 下一跳", "Search subnet / host / next hop")));

        ui.add_space(10.0);
        if !running {
            let (row, _) = ui.allocate_exact_size(Vec2::new(w, 46.0), Sense::hover());
            txt(&p, Pos2::new(row.left() + 14.0, row.center().y), Align2::LEFT_CENTER, i18n::t("网络未运行，启动后显示内核路由表", "Network stopped. Start to view routing table."), FONT_BASE, DIM());
            return;
        }

        let (th, _) = ui.allocate_exact_size(Vec2::new(w, 26.0), Sense::hover());
        let cols: [(&str, f32); 6] = [
            (i18n::t("目标", "Target"), 0.00),
            (i18n::t("主机名", "Hostname"), 0.18),
            (i18n::t("下一跳", "Next Hop"), 0.36),
            (i18n::t("跳数", "Hops"), 0.56),
            (i18n::t("路径延迟", "Latency"), 0.63),
            (i18n::t("代理网段", "Proxy CIDRs"), 0.75),
        ];
        for (label, fx) in cols.iter() {
            let dx = if *fx == 0.0 { 14.0 } else { 0.0 };
            txt(&p, Pos2::new(th.left() + th.width() * fx + dx, th.center().y), Align2::LEFT_CENTER, *label, FONT_SM, DIM());
        }
        p.hline(th.x_range(), th.bottom() - 0.5, Stroke::new(1.0, BORDER()));

        let q = self.route_query.trim().to_lowercase();
        let routes = self.routes.clone();
        let mut shown = 0;
        for route in routes.iter() {
            let proxy_full = route.proxy_cidrs.join(", ");
            if !q.is_empty()
                && !route.ipv4.contains(&q)
                && !route.hostname.to_lowercase().contains(&q)
                && !route.next_hop.to_lowercase().contains(&q)
                && !proxy_full.to_lowercase().contains(&q)
            {
                continue;
            }
            shown += 1;
            let (row, resp) = ui.allocate_exact_size(Vec2::new(w, 40.0), Sense::hover());
            let target = if route.ipv4.is_empty() { "—".to_owned() } else { route.ipv4.clone() };
            mono(&p, Pos2::new(row.left() + 14.0, row.center().y), Align2::LEFT_CENTER, &target, FONT_BASE, TEXT());
            let host = if route.hostname.is_empty() {
                "—"
            } else {
                short_peer_name(&route.hostname)
            };
            txt(&p, Pos2::new(row.left() + row.width() * 0.18, row.center().y), Align2::LEFT_CENTER, truncate(host, 22), FONT_BASE, MUTED());
            let hop = if route.next_hop.is_empty() { "本机" } else { short_peer_name(&route.next_hop) };
            txt(&p, Pos2::new(row.left() + row.width() * 0.36, row.center().y), Align2::LEFT_CENTER, truncate(hop, 18), FONT_SM, MUTED());
            txt(&p, Pos2::new(row.left() + row.width() * 0.56, row.center().y), Align2::LEFT_CENTER, format!("{:.0}", route.hops), FONT_SM, MUTED());
            let latency = if route.latency > 0.0 { format!("{:.1} ms", route.latency) } else { "—".to_owned() };
            txt(&p, Pos2::new(row.left() + row.width() * 0.63, row.center().y), Align2::LEFT_CENTER, latency, FONT_SM, lat_color(route.latency.max(0.0) as u32));
            let proxy_x = row.left() + row.width() * 0.75;
            match route.proxy_cidrs.as_slice() {
                [] => txt(&p, Pos2::new(proxy_x, row.center().y), Align2::LEFT_CENTER, "—", FONT_SM, DIM()),
                [only] => txt(&p, Pos2::new(proxy_x, row.center().y), Align2::LEFT_CENTER, truncate(only, 30), FONT_SM, DIM()),
                [first, rest @ ..] => {
                    txt(&p, Pos2::new(proxy_x, row.top() + 6.0), Align2::LEFT_TOP, truncate(first, 30), FONT_XS, MUTED());
                    txt(&p, Pos2::new(proxy_x, row.bottom() - 6.0), Align2::LEFT_BOTTOM, truncate(&rest.join(", "), 40), FONT_XS, DIM());
                }
            }
            p.hline(row.x_range(), row.bottom() - 0.5, Stroke::new(1.0, line_soft()));
            if route.hostname.chars().count() > 20 || hop.chars().count() > 16 || route.proxy_cidrs.len() > 1 {
                resp.on_hover_text(format!(
                    "主机名：{}\n下一跳：{}\n代理网段：{}",
                    if route.hostname.is_empty() { "—" } else { &route.hostname },
                    hop,
                    if proxy_full.is_empty() { "—" } else { &proxy_full },
                ));
            }
        }

        if shown == 0 {
            let (row, _) = ui.allocate_exact_size(Vec2::new(w, 46.0), Sense::hover());
            let message = if self.routes.is_empty() {
                i18n::t("等待内核路由数据…", "Waiting for routing table…")
            } else {
                i18n::t("当前筛选条件下没有路由", "No matching routes")
            };
            txt(&p, Pos2::new(row.left() + 14.0, row.center().y), Align2::LEFT_CENTER, message, FONT_BASE, DIM());
        }
    }

    fn proxy_label(&self) -> String {
        let value = self.kernel_proxy.as_str();
        if value == "direct" || value.is_empty() {
            i18n::t("直连 GitHub", "Direct (GitHub)").to_owned()
        } else if value == "mirror" {
            if self.custom_proxy.trim().is_empty() {
                i18n::t("自定义镜像前缀（未填写）", "Custom Mirror (empty)").to_owned()
            } else {
                format!("{}{}", i18n::t("镜像：", "Mirror: "), truncate(&self.custom_proxy, 36))
            }
        } else if let Some(addr) = value.strip_prefix("local:") {
            match self.proxies.iter().find(|p| p.addr == addr) {
                Some(proxy) => format!("{} · {}", proxy.display_label(), proxy.addr),
                None => format!("{} {addr}", i18n::t("本地代理", "Local Proxy")),
            }
        } else {
            value.to_owned()
        }
    }

    fn settings_tab(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();

        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(i18n::t("后台服务", "Background Service")).size(FONT_LG).color(TEXT()));
                ui.add_space(8.0);
                let (color, text) = if self.service_running {
                    (OK(), i18n::t("运行中", "Running"))
                } else {
                    (ERR(), i18n::t("不可用", "Unavailable"))
                };
                let (dot, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                ui.painter().circle_filled(dot.center(), 3.0, color);
                ui.label(RichText::new(text).size(FONT_SM).color(color));
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if self.service_running {
                    if kit::button(ui, kit::Btn::new(i18n::t("刷新状态", "Refresh"))).clicked() {
                        let _ = self.actions.send(service::Action::Refresh);
                        self.toast(&ctx, i18n::t("正在刷新后台服务状态…", "Refreshing service status…"), true);
                    }
                } else if kit::button(
                    ui,
                    kit::Btn::new(i18n::t("启动后台服务", "Start Service")).kind(kit::BtnKind::Primary),
                )
                .clicked()
                {
                    let _ = self.actions.send(service::Action::StartService);
                    self.toast(&ctx, i18n::t("正在启动后台服务…", "Starting background service…"), true);
                }
                let inst_lbl = if i18n::is_en() {
                    format!("{} networks", self.instances.len())
                } else {
                    format!("{} 个网络实例", self.instances.len())
                };
                ui.label(RichText::new(inst_lbl).size(FONT_SM).color(MUTED()));
                if let Some(err) = self.service_error.clone() {
                    ui.label(RichText::new(truncate(&err, 48)).size(FONT_SM).color(ERR()));
                }
            });
        });

        ui.add_space(8.0);
        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(i18n::t("外观与语言", "Appearance & Language")).size(FONT_LG).color(TEXT()));
                ui.add_space(8.0);
                ui.label(RichText::new(i18n::t("主题与语言会立即生效并记住选择", "Changes apply immediately and are saved")).size(FONT_SM).color(DIM()));
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(i18n::t("主题：", "Theme:")).size(FONT_SM).color(MUTED()));
                let mut pick: Option<theme::Mode> = None;
                for mode in [theme::Mode::System, theme::Mode::Dark, theme::Mode::Light] {
                    let lbl = match mode {
                        theme::Mode::System => i18n::t("跟随系统", "System"),
                        theme::Mode::Dark => i18n::t("深色", "Dark"),
                        theme::Mode::Light => i18n::t("浅色", "Light"),
                    };
                    if ui.selectable_label(self.theme_mode == mode, lbl).clicked() {
                        pick = Some(mode);
                    }
                }
                if let Some(mode) = pick {
                    self.theme_mode = mode;
                    settings::write_theme_mode(mode.as_str());
                    self.apply_theme(&ctx);
                    self.toast(&ctx, format!("{}: {}", i18n::t("主题", "Theme"), mode.label()), true);
                }
                ui.add_space(18.0);
                ui.label(RichText::new(i18n::t("语言：", "Language:")).size(FONT_SM).color(MUTED()));
                if let Some(pick_lang) = kit::segmented(
                    ui,
                    "ui-language-picker",
                    &["简体中文", "English"],
                    usize::from(self.lang == i18n::Lang::En),
                ) {
                    let next = if pick_lang == 1 { i18n::Lang::En } else { i18n::Lang::Zh };
                    if next != self.lang {
                        self.lang = next;
                        i18n::set(next);
                        settings::write_language(next.as_str());
                        self.toast(&ctx, format!("{}：{}", i18n::t("界面语言", "Language"), next.label()), true);
                    }
                }
            });
        });

        ui.add_space(8.0);
        let current_kernel = self.node.as_ref().map(|n| n.version.clone()).unwrap_or_default();
        let kernel_running = self.active_running();
        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(i18n::t("内核版本管理", "Core Version")).size(FONT_LG).color(TEXT()));
                ui.add_space(8.0);
                let current = if current_kernel.is_empty() {
                    if kernel_running {
                        i18n::t("当前内核：读取中…", "Current core: reading…").to_owned()
                    } else {
                        i18n::t("当前内核：未知（启动网络后读取）", "Current core: unknown (start a network)").to_owned()
                    }
                } else {
                    format!("{}{current_kernel}", i18n::t("当前内核：", "Current core: "))
                };
                ui.label(RichText::new(current).size(FONT_SM).color(MUTED()));
            });
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                ui.label(RichText::new(i18n::t("下载方式", "Download via")).size(FONT_BASE).color(MUTED()));
                egui::ComboBox::from_id_salt("kernel-proxy")
                    .selected_text(self.proxy_label())
                    .width(240.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.kernel_proxy, "direct".to_owned(), i18n::t("直连 GitHub", "Direct (GitHub)"));
                        let proxies = self.proxies.clone();
                        for proxy in proxies {
                            let value = format!("local:{}", proxy.addr);
                            let label = format!("{} · {}", proxy.display_label(), proxy.addr);
                            ui.selectable_value(&mut self.kernel_proxy, value, label);
                        }
                        ui.selectable_value(&mut self.kernel_proxy, "mirror".to_owned(), i18n::t("自定义镜像前缀", "Custom Mirror"));
                    });
                if kit::button(ui, kit::Btn::new(i18n::t("检测本地代理", "Detect Local Proxy"))).clicked() {
                    let _ = self.actions.send(service::Action::DetectProxies);
                }
                if self.proxies_scanned && self.proxies.is_empty() {
                    ui.label(RichText::new(i18n::t("未发现可用代理", "No local proxy found")).size(FONT_XS).color(DIM()));
                }
            });
            if self.kernel_proxy == "mirror" {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(i18n::t("镜像前缀", "Mirror URL")).size(FONT_BASE).color(MUTED()));
                    let width = (ui.available_width() - 4.0).max(160.0);
                    ui.add_sized(
                        [width, 26.0],
                        egui::TextEdit::singleline(&mut self.custom_proxy)
                            .hint_text("https://ghfast.top"),
                    );
                });
            }

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(i18n::t("目标版本", "Target Version")).size(FONT_BASE).color(MUTED()));
                let selected = if self.selected_version.is_empty() {
                    i18n::t("最新版本（自动选择）", "Latest (Auto)").to_owned()
                } else {
                    self.selected_version.clone()
                };
                egui::ComboBox::from_id_salt("kernel-version")
                    .selected_text(selected)
                    .width(240.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.selected_version, String::new(), i18n::t("最新版本（自动选择）", "Latest (Auto)"));
                        let versions = self.releases.as_ref().map(|r| r.versions.clone()).unwrap_or_default();
                        for version in versions {
                            ui.selectable_value(&mut self.selected_version, version.clone(), version);
                        }
                    });
                if kit::button(
                    ui,
                    kit::Btn::new(if self.releases_loading {
                        i18n::t("获取中…", "Fetching…")
                    } else {
                        i18n::t("获取版本列表", "Fetch Releases")
                    })
                    .enabled(!self.releases_loading),
                )
                .clicked()
                {
                    let proxy = self.effective_proxy();
                    self.releases_loading = true;
                    self.releases_error = None;
                    let _ = self.actions.send(service::Action::CheckReleases { proxy });
                }
            });
            if let Some(info) = &self.releases {
                if let Some(latest) = &info.latest {
                    let msg = if i18n::is_en() {
                        format!("Latest on GitHub: {latest} · {} releases", info.versions.len())
                    } else {
                        format!("GitHub 最新版本：{latest} · 共 {} 个可用版本", info.versions.len())
                    };
                    ui.label(RichText::new(msg).size(FONT_SM).color(OK()));
                }
            }
            if let Some(err) = self.releases_error.clone() {
                ui.label(RichText::new(truncate(&err, 96)).size(FONT_SM).color(ERR()));
            }

            ui.add_space(8.0);
            let busy = self.kernel.as_ref().map(|k| !k.terminal()).unwrap_or(false);
            ui.horizontal(|ui| {
                let can_update = self.service_running && !busy;
                if kit::button(
                    ui,
                    kit::Btn::new(i18n::t("下载并安装", "Download & Install"))
                        .kind(kit::BtnKind::Primary)
                        .enabled(can_update),
                )
                .clicked()
                {
                    self.start_kernel_update(&ctx);
                }
                if busy
                    && kit::button(ui, kit::Btn::new(i18n::t("取消更新", "Cancel")))
                        .clicked()
                {
                    let _ = self.actions.send(service::Action::KernelCancel);
                }
                if let Some(kernel) = &self.kernel {
                    ui.label(RichText::new(format!("{} · {:.0}%", kernel.phase_label(), kernel.percent)).size(FONT_SM).color(MUTED()));
                }
            });

            if let Some(kernel) = self.kernel.clone() {
                ui.add_space(4.0);
                let fraction = (kernel.percent as f32 / 100.0).clamp(0.0, 1.0);
                ui.add(
                    egui::ProgressBar::new(fraction)
                        .desired_width(ui.available_width().min(540.0))
                        .text(format!("{:.0}%", kernel.percent)),
                );
                let detail = if kernel.total > 1 {
                    format!(
                        "{} / {}",
                        service::format_bytes(kernel.downloaded as f64),
                        service::format_bytes(kernel.total as f64)
                    )
                } else if kernel.downloaded > 1 {
                    service::format_bytes(kernel.downloaded as f64)
                } else {
                    String::new()
                };
                let color = if kernel.status == "failed" {
                    ERR()
                } else if kernel.status == "completed" {
                    OK()
                } else {
                    MUTED()
                };
                let kmsg = kernel.display_message();
                let line = if detail.is_empty() {
                    format!("{} · {}", kernel.phase_label(), truncate(&kmsg, 56))
                } else {
                    format!("{} · {} · {}", kernel.phase_label(), detail, truncate(&kmsg, 56))
                };
                ui.label(RichText::new(line).size(FONT_SM).color(color));
            }
        });

        ui.add_space(8.0);
        card_frame().show(ui, |ui| {
            ui.label(RichText::new(i18n::t("开机自启", "Launch at Startup")).size(FONT_LG).color(TEXT()));
            ui.add_space(4.0);
            let current_enabled = self.autostart.as_ref().map(|a| a.enabled).unwrap_or(false);
            let mut enabled = current_enabled;
            let mut minimized = self.autostart_min;
            ui.horizontal(|ui| {
                if kit::switch(ui, enabled) {
                    enabled = !enabled;
                }
                ui.label(RichText::new(i18n::t("登录时自动启动", "Start automatically at sign-in")).size(FONT_BASE).color(MUTED()));
            });
            ui.horizontal(|ui| {
                let mut flipped = false;
                ui.add_enabled_ui(enabled, |ui| {
                    flipped = kit::switch(ui, minimized);
                });
                if flipped {
                    minimized = !minimized;
                }
                ui.label(
                    RichText::new(i18n::t("启动后最小化到托盘", "Start minimized to system tray"))
                        .size(FONT_BASE)
                        .color(if enabled { MUTED() } else { DIM() }),
                );
                if !enabled {
                    ui.label(RichText::new(i18n::t("开启自启后可设置", "Enable startup first")).size(FONT_XS).color(DIM()));
                }
            });
            if enabled != current_enabled || (enabled && minimized != self.autostart_min) {
                self.autostart_min = minimized;
                if let Some(state) = self.autostart.as_mut() {
                    state.enabled = enabled;
                    state.minimized = minimized;
                }
                let _ = self.actions.send(service::Action::AutostartSet { enabled, minimized });
            }

            let registration = self
                .autostart
                .as_ref()
                .filter(|a| a.enabled)
                .map(|a| (a.path.clone(), a.minimized));
            if let Some((path, registered_min)) = registration {
                let current = std::env::current_exe().ok();
                let mismatch = match &current {
                    Some(exe) => {
                        !path.is_empty()
                            && exe.to_string_lossy().to_lowercase() != path.to_lowercase()
                    }
                    None => false,
                };
                ui.add_space(2.0);
                let text = if path.is_empty() {
                    i18n::t("注册表值缺失", "Registry entry missing").to_owned()
                } else {
                    format!("{}{path}", i18n::t("注册路径：", "Registered path: "))
                };
                ui.label(RichText::new(truncate(&text, 96)).size(FONT_SM).color(if mismatch { WARN() } else { MUTED() }));
                if mismatch {
                    ui.label(
                        RichText::new(i18n::t(
                            "注册路径与当前程序位置不一致，自启动将无法生效。",
                            "Registered path does not match current executable; startup may fail.",
                        ))
                        .size(FONT_SM)
                        .color(WARN()),
                    );
                    if kit::button(ui, kit::Btn::new(i18n::t("修复自启路径", "Fix Startup Path"))).clicked() {
                        let _ = self.actions.send(service::Action::AutostartSet { enabled: true, minimized: registered_min });
                        self.toast(&ctx, i18n::t("正在重新注册自启动…", "Re-registering startup entry…"), true);
                    }
                }
            }
        });

        ui.add_space(8.0);
        self.backup_settings_card(ui, &ctx);

        ui.add_space(8.0);
        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(i18n::t("客户端更新", "Client Updates")).size(FONT_LG).color(TEXT()));
                ui.add_space(8.0);
                ui.label(RichText::new(format!("{} {VERSION}", i18n::t("当前", "Current"))).size(FONT_SM).color(MUTED()));
                if let Some(offer) = &self.update_offer {
                    ui.label(
                        RichText::new(format!("{} v{}", i18n::t("最新", "Latest"), offer.version))
                            .size(FONT_SM)
                            .color(ACCENT()),
                    );
                }
            });
            ui.add_space(4.0);
            let hint = match self.update_phase {
                UpdatePhase::Checking => i18n::t("正在检查更新…", "Checking for updates…"),
                _ => i18n::t(
                    "启动后自动检查，每 6 小时一次；更新只替换客户端程序，不改动内核与网络配置",
                    "Checks automatically on launch and every 6h; updates only the UI binary without touching core or configs.",
                ),
            };
            ui.label(RichText::new(hint).size(FONT_XS).color(DIM()));
            if let Some(err) = &self.update_error {
                ui.add_space(2.0);
                ui.label(RichText::new(truncate(err, 96)).size(FONT_SM).color(WARN()));
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let checking = self.update_phase == UpdatePhase::Checking;
                if kit::button(
                    ui,
                    kit::Btn::new(if checking {
                        i18n::t("检查中…", "Checking…")
                    } else {
                        i18n::t("检查更新", "Check for Updates")
                    })
                    .enabled(!checking && self.update_rx.is_none()),
                )
                .clicked()
                {
                    self.start_update_check(&ctx, true);
                }
                if self.update_offer.is_some() {
                    let primary = if self.update_phase == UpdatePhase::Ready {
                        i18n::t("重启并完成更新", "Restart to Apply")
                    } else {
                        i18n::t("立即更新", "Update Now")
                    };
                    if self.update_phase != UpdatePhase::Downloading
                        && kit::button(ui, kit::Btn::new(primary).kind(kit::BtnKind::Primary))
                            .clicked()
                    {
                        if self.update_phase == UpdatePhase::Ready {
                            self.apply_update(&ctx);
                        } else {
                            self.start_update_download(&ctx);
                        }
                    }
                    if kit::button(ui, kit::Btn::new(i18n::t("跳过此版本", "Skip Version")).kind(kit::BtnKind::Ghost))
                        .clicked()
                    {
                        self.skip_update(&ctx);
                    }
                }
            });
            if self.update_phase == UpdatePhase::Downloading {
                let (done, total) = self.update_progress;
                let fraction = if total > 0 {
                    (done as f32 / total as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                ui.add_space(4.0);
                ui.add(
                    egui::ProgressBar::new(fraction)
                        .desired_width(ui.available_width().min(420.0))
                        .text(format!(
                            "{} / {}",
                            service::format_bytes(done as f64),
                            service::format_bytes(total as f64)
                        )),
                );
            }
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!("{} {VERSION}", i18n::t("EasyTier 原生客户端", "EasyTier Native Client")))
                    .size(FONT_XS)
                    .color(DIM()),
            );
        });
    }

    fn backup_settings_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let enabled_count = usize::from(self.backup_cfg.local_enabled)
            + usize::from(self.backup_cfg.webdav_enabled)
            + usize::from(self.backup_cfg.gist_enabled);
        let busy = self.backup_busy;

        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(i18n::t("加密备份与多渠道同步", "Encrypted Multi-Channel Backup")).size(FONT_LG).color(TEXT()));
                ui.add_space(6.0);
                kit::chip(
                    ui,
                    "Argon2id · AES-256-GCM",
                    ACCENT(),
                    ACCENT().gamma_multiply(0.14),
                );
                if self.backup_cfg.last_synced_revision > 0 {
                    ui.add_space(4.0);
                    let rev_lbl = if self.backup_cfg.last_synced_device.is_empty() {
                        format!("v{}", self.backup_cfg.last_synced_revision)
                    } else {
                        format!(
                            "v{} · {}",
                            self.backup_cfg.last_synced_revision,
                            self.backup_cfg.last_synced_device
                        )
                    };
                    kit::chip(ui, &rev_lbl, OK(), OK().gamma_multiply(0.14));
                }
                if !self.backup_cfg.last_backup_at.is_empty() {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!(
                            "{}{}",
                            i18n::t("上次备份：", "Last backup: "),
                            self.backup_cfg.last_backup_at
                        ))
                        .size(FONT_XS)
                        .color(DIM()),
                    );
                }
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new(i18n::t(
                    "本机零知识加密后上传；自动剥离本机 instance_id 与主机名，跨设备恢复不冲突",
                    "Zero-knowledge client encryption; strips device-local instance_id & hostname for conflict-free multi-PC sync.",
                ))
                .size(FONT_XS)
                .color(DIM()),
            );

            if let Some(meta) = self.backup_conflict.clone() {
                ui.add_space(8.0);
                egui::Frame::new()
                    .fill(WARN().gamma_multiply(if is_light() { 0.10 } else { 0.14 }))
                    .stroke(Stroke::new(1.0, WARN().gamma_multiply(0.55)))
                    .corner_radius(CornerRadius::same(RADIUS))
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        let dev = if meta.device_name.is_empty() {
                            "其他设备"
                        } else {
                            meta.device_name.as_str()
                        };
                        ui.label(
                            RichText::new(format!(
                                "⚠ 检测到云端更新冲突：{} 已有 v{}（来自 {dev}，{} 个网络，{}）",
                                meta.channel.label(),
                                meta.revision,
                                meta.instance_count,
                                meta.updated_at
                            ))
                            .font(bold_font(FONT_SM))
                            .color(WARN()),
                        );
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if kit::button(
                                ui,
                                kit::Btn::new(i18n::t("先合并云端再备份", "Merge & Backup"))
                                    .kind(kit::BtnKind::Primary)
                                    .enabled(!busy),
                            )
                            .clicked()
                            {
                                self.start_restore_opts(ctx, meta.channel, false, true);
                            }
                            if kit::button(
                                ui,
                                kit::Btn::new(i18n::t("强制覆盖云端", "Force Overwrite Cloud"))
                                    .kind(kit::BtnKind::Danger)
                                    .enabled(!busy),
                            )
                            .clicked()
                            {
                                self.start_backup_all(ctx, true, false);
                            }
                            if kit::button(
                                ui,
                                kit::Btn::new(i18n::t("拉取云端覆盖本机", "Pull Cloud (Replace Local)")).enabled(!busy),
                            )
                            .clicked()
                            {
                                self.start_restore_opts(ctx, meta.channel, true, false);
                            }
                        });
                    });
            }

            ui.add_space(10.0);
            let mut changed = false;
            ui.horizontal(|ui| {
                form_label(ui, i18n::t("主备份密码", "Passphrase"));
                let r = ui.add_sized(
                    [260.0, CONTROL_H],
                    egui::TextEdit::singleline(&mut self.backup_cfg.passphrase)
                        .password(!self.backup_show_secrets)
                        .hint_text(i18n::t("设置加密/解密主密码（至少 4 位）", "Master passphrase (min 4 chars)")),
                );
                if r.changed() {
                    changed = true;
                }
                if kit::button(
                    ui,
                    kit::Btn::new(if self.backup_show_secrets {
                        i18n::t("隐藏", "Hide")
                    } else {
                        i18n::t("显示", "Show")
                    })
                    .kind(kit::BtnKind::Ghost),
                )
                .clicked()
                {
                    self.backup_show_secrets = !self.backup_show_secrets;
                }
                if kit::button(ui, kit::Btn::new(i18n::t("保存凭据", "Save"))).clicked() {
                    backup::save_config(&self.backup_cfg);
                    self.toast(ctx, i18n::t("已安全保存备份配置与凭据", "Backup settings saved"), true);
                }
            });

            ui.add_space(10.0);
            let ch_labels = [
                if self.backup_cfg.local_enabled {
                    i18n::t("● 本地文件", "● Local File")
                } else {
                    i18n::t("本地文件", "Local File")
                },
                if self.backup_cfg.webdav_enabled { "● WebDAV" } else { "WebDAV" },
                if self.backup_cfg.gist_enabled { "● GitHub Gist" } else { "GitHub Gist" },
            ];
            if let Some(pick) = kit::segmented(ui, "backup-channel-tab", &ch_labels, self.backup_channel_tab) {
                self.backup_channel_tab = pick;
            }
            ui.add_space(8.0);

            egui::Frame::new()
                .fill(if is_light() { BG() } else { INPUT() })
                .stroke(Stroke::new(1.0, BORDER()))
                .corner_radius(CornerRadius::same(RADIUS))
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    let field_w = (ui.available_width() - FORM_LABEL_W - 16.0).clamp(200.0, 460.0);
                    match self.backup_channel_tab {
                        0 => {
                            ui.horizontal(|ui| {
                                form_label(ui, i18n::t("启用本地备份", "Enable Local"));
                                if kit::switch(ui, self.backup_cfg.local_enabled) {
                                    self.backup_cfg.local_enabled = !self.backup_cfg.local_enabled;
                                    changed = true;
                                }
                                ui.add_space(8.0);
                                ui.label(
                                    RichText::new(i18n::t(
                                        "导出为 .etvault 加密文件，便于离线归档或 U 盘迁移",
                                        "Export encrypted .etvault file for offline archive or migration",
                                    ))
                                    .size(FONT_XS)
                                    .color(DIM()),
                                );
                            });
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                form_label(ui, i18n::t("备份文件路径", "Backup File Path"));
                                if ui
                                    .add_sized(
                                        [field_w, CONTROL_H],
                                        egui::TextEdit::singleline(&mut self.backup_cfg.local_path)
                                            .hint_text("C:\\Users\\...\\easytier-backup.etvault"),
                                    )
                                    .changed()
                                {
                                    changed = true;
                                }
                            });
                            ui.add_space(8.0);
                            if kit::button(
                                ui,
                                kit::Btn::new(i18n::t("从本地文件恢复", "Restore from Local File")).enabled(!busy),
                            )
                            .clicked()
                            {
                                self.start_restore(ctx, backup::Channel::Local);
                            }
                        }
                        1 => {
                            ui.horizontal(|ui| {
                                form_label(ui, i18n::t("启用 WebDAV", "Enable WebDAV"));
                                if kit::switch(ui, self.backup_cfg.webdav_enabled) {
                                    self.backup_cfg.webdav_enabled = !self.backup_cfg.webdav_enabled;
                                    changed = true;
                                }
                                ui.add_space(8.0);
                                ui.label(
                                    RichText::new(i18n::t(
                                        "支持坚果云、Nextcloud、Alist、群晖等标准 WebDAV",
                                        "Compatible with Nextcloud, Jianguoyun, Alist, Synology WebDAV",
                                    ))
                                    .size(FONT_XS)
                                    .color(DIM()),
                                );
                            });
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                form_label(ui, i18n::t("目录或文件 URL", "Folder / File URL"));
                                if ui
                                    .add_sized(
                                        [field_w, CONTROL_H],
                                        egui::TextEdit::singleline(&mut self.backup_cfg.webdav_url)
                                            .hint_text("https://dav.example.com/dav/EasyTier/"),
                                    )
                                    .changed()
                                {
                                    changed = true;
                                }
                            });
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                form_label(ui, i18n::t("用户名", "Username"));
                                if ui
                                    .add_sized(
                                        [field_w, CONTROL_H],
                                        egui::TextEdit::singleline(&mut self.backup_cfg.webdav_user)
                                            .hint_text(i18n::t("WebDAV 账号 / 邮箱", "WebDAV account / email")),
                                    )
                                    .changed()
                                {
                                    changed = true;
                                }
                            });
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                form_label(ui, i18n::t("应用密码", "App Password"));
                                if ui
                                    .add_sized(
                                        [field_w, CONTROL_H],
                                        egui::TextEdit::singleline(&mut self.backup_cfg.webdav_pass)
                                            .password(!self.backup_show_secrets)
                                            .hint_text(i18n::t("WebDAV 密码或应用专用密码", "WebDAV password or app password")),
                                    )
                                    .changed()
                                {
                                    changed = true;
                                }
                            });
                            ui.add_space(8.0);
                            if kit::button(
                                ui,
                                kit::Btn::new(i18n::t("从 WebDAV 恢复", "Restore from WebDAV")).enabled(!busy),
                            )
                            .clicked()
                            {
                                self.start_restore(ctx, backup::Channel::WebDav);
                            }
                        }
                        _ => {
                            let logged_in = !self.backup_cfg.gist_token.trim().is_empty();
                            let waiting_device = self.backup_device_rx.is_some();
                            ui.horizontal(|ui| {
                                form_label(ui, i18n::t("启用 Gist", "Enable Gist"));
                                if kit::switch(ui, self.backup_cfg.gist_enabled) {
                                    self.backup_cfg.gist_enabled = !self.backup_cfg.gist_enabled;
                                    changed = true;
                                }
                                ui.add_space(8.0);
                                if logged_in {
                                    let who = if self.backup_cfg.gist_user.is_empty() {
                                        i18n::t("已授权 GitHub", "GitHub Connected").to_owned()
                                    } else {
                                        format!("{} @{}", i18n::t("已授权", "Connected"), self.backup_cfg.gist_user)
                                    };
                                    kit::chip(ui, &who, OK(), OK().gamma_multiply(0.14));
                                    if kit::button(
                                        ui,
                                        kit::Btn::new(i18n::t("退出登录", "Sign Out")).kind(kit::BtnKind::Ghost),
                                    )
                                    .clicked()
                                    {
                                        self.backup_cfg.gist_token.clear();
                                        self.backup_cfg.gist_user.clear();
                                        self.backup_cfg.gist_id.clear();
                                        changed = true;
                                        self.toast(ctx, i18n::t("已退出 GitHub Gist 授权", "Signed out of GitHub Gist"), true);
                                    }
                                } else {
                                    ui.label(
                                        RichText::new(i18n::t(
                                            "通过设备码授权一次即可自动发现/创建私有 Gist，无需手填 Gist ID",
                                            "Authorize once via Device Code; auto-discovers or creates a private Gist",
                                        ))
                                        .size(FONT_XS)
                                        .color(DIM()),
                                    );
                                }
                            });

                            ui.add_space(8.0);
                            if let Some(info) = self.backup_device_code.clone() {
                                egui::Frame::new()
                                    .fill(CARD())
                                    .stroke(Stroke::new(1.0, ACCENT().gamma_multiply(0.45)))
                                    .corner_radius(CornerRadius::same(RADIUS))
                                    .inner_margin(egui::Margin::same(10))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(RichText::new(i18n::t("一次性设备码：", "Device Code:")).size(FONT_SM).color(MUTED()));
                                            ui.label(
                                                RichText::new(&info.user_code)
                                                    .font(bold_font(FONT_XL))
                                                    .color(ACCENT()),
                                            );
                                            ui.add_space(8.0);
                                            if kit::button(ui, kit::Btn::new(i18n::t("复制并打开授权页", "Copy & Open Browser")).kind(kit::BtnKind::Primary)).clicked() {
                                                ctx.copy_text(info.user_code.clone());
                                                open_browser(ctx, &info.verification_uri);
                                                self.toast(ctx, i18n::t("已复制设备码并打开浏览器", "Device code copied & browser opened"), true);
                                            }
                                            if kit::button(ui, kit::Btn::new(i18n::t("取消", "Cancel")).kind(kit::BtnKind::Ghost)).clicked() {
                                                self.cancel_github_device_login();
                                                self.backup_status = Some((i18n::t("已取消设备码授权", "Device login cancelled").to_owned(), false));
                                            }
                                        });
                                        ui.add_space(4.0);
                                        ui.label(
                                            RichText::new(format!(
                                                "{} {}…",
                                                i18n::t("等待你在浏览器完成授权：", "Waiting for authorization at"),
                                                info.verification_uri
                                            ))
                                            .size(FONT_XS)
                                            .color(DIM()),
                                        );
                                    });
                            } else if !logged_in {
                                if backup::effective_github_client_id(&self.backup_cfg).is_empty() {
                                    ui.horizontal(|ui| {
                                        form_label(ui, "OAuth Client ID");
                                        if ui
                                            .add_sized(
                                                [field_w - 90.0, CONTROL_H],
                                                egui::TextEdit::singleline(&mut self.backup_cfg.gist_client_id)
                                                    .hint_text("GitHub OAuth App Client ID"),
                                            )
                                            .changed()
                                        {
                                            changed = true;
                                        }
                                        if kit::button(ui, kit::Btn::new(i18n::t("创建 App", "New App")).kind(kit::BtnKind::Ghost)).clicked() {
                                            open_browser(ctx, "https://github.com/settings/developers");
                                        }
                                    });
                                    ui.add_space(6.0);
                                }
                                ui.horizontal(|ui| {
                                    if kit::button(
                                        ui,
                                        kit::Btn::new(if waiting_device {
                                            i18n::t("请求设备码中…", "Requesting code…")
                                        } else {
                                            i18n::t("设备码一键登录 GitHub", "Sign in with GitHub Device Code")
                                        })
                                        .kind(kit::BtnKind::Primary)
                                        .enabled(!waiting_device && !busy),
                                    )
                                    .clicked()
                                    {
                                        self.start_github_device_login(ctx);
                                    }
                                    if kit::button(
                                        ui,
                                        kit::Btn::new(if self.backup_gist_advanced {
                                            i18n::t("收起高级设置", "Hide Advanced")
                                        } else {
                                            i18n::t("高级 / 手动 Token", "Advanced / Token")
                                        })
                                        .kind(kit::BtnKind::Ghost),
                                    )
                                    .clicked()
                                    {
                                        self.backup_gist_advanced = !self.backup_gist_advanced;
                                    }
                                });
                            } else {
                                ui.horizontal(|ui| {
                                    if kit::button(
                                        ui,
                                        kit::Btn::new(i18n::t("从 GitHub Gist 恢复", "Restore from GitHub Gist")).enabled(!busy),
                                    )
                                    .clicked()
                                    {
                                        self.start_restore(ctx, backup::Channel::Gist);
                                    }
                                    if kit::button(
                                        ui,
                                        kit::Btn::new(if self.backup_gist_advanced {
                                            i18n::t("收起高级设置", "Hide Advanced")
                                        } else {
                                            i18n::t("高级设置", "Advanced")
                                        })
                                        .kind(kit::BtnKind::Ghost),
                                    )
                                    .clicked()
                                    {
                                        self.backup_gist_advanced = !self.backup_gist_advanced;
                                    }
                                });
                            }

                            if self.backup_gist_advanced {
                                ui.add_space(8.0);
                                ui.horizontal(|ui| {
                                    form_label(ui, "OAuth Client ID");
                                    if ui
                                        .add_sized(
                                            [field_w, CONTROL_H],
                                            egui::TextEdit::singleline(&mut self.backup_cfg.gist_client_id)
                                                .hint_text(i18n::t("可选：自定义 GitHub OAuth App Client ID", "Optional custom OAuth Client ID")),
                                        )
                                        .changed()
                                    {
                                        changed = true;
                                    }
                                });
                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    form_label(ui, "GitHub Token");
                                    if ui
                                        .add_sized(
                                            [field_w, CONTROL_H],
                                            egui::TextEdit::singleline(&mut self.backup_cfg.gist_token)
                                                .password(!self.backup_show_secrets)
                                                .hint_text(i18n::t("可选：手动填入具备 gist 权限的 Token", "Optional Personal Access Token (gist scope)")),
                                        )
                                        .changed()
                                    {
                                        changed = true;
                                    }
                                });
                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    form_label(ui, "Gist ID");
                                    if ui
                                        .add_sized(
                                            [field_w, CONTROL_H],
                                            egui::TextEdit::singleline(&mut self.backup_cfg.gist_id)
                                                .hint_text(i18n::t("通常留空即可，备份/恢复会自动发现或创建", "Leave empty to auto-discover or create")),
                                        )
                                        .changed()
                                    {
                                        changed = true;
                                    }
                                });
                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    form_label(ui, i18n::t("文件名", "Filename"));
                                    if ui
                                        .add_sized(
                                            [field_w, CONTROL_H],
                                            egui::TextEdit::singleline(&mut self.backup_cfg.gist_filename)
                                                .hint_text("easytier-backup.etvault"),
                                        )
                                        .changed()
                                    {
                                        changed = true;
                                    }
                                });
                            }
                        }
                    }
                });

            if changed {
                backup::save_config(&self.backup_cfg);
            }

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                form_label(ui, i18n::t("变更自动备份", "Auto-backup"));
                if kit::switch(ui, self.backup_cfg.auto_backup) {
                    self.backup_cfg.auto_backup = !self.backup_cfg.auto_backup;
                    backup::save_config(&self.backup_cfg);
                }
                ui.add_space(8.0);
                ui.label(
                    RichText::new(i18n::t(
                        "保存/新建/删除网络 3 秒后自动检测内容变化并静默备份（遇冲突不覆盖）",
                        "Silently backs up 3s after config edits when content changes (never overwrites conflicts)",
                    ))
                    .size(FONT_XS)
                    .color(DIM()),
                );
            });

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let backup_lbl = if busy {
                    i18n::t("正在处理…", "Working…").to_owned()
                } else {
                    format!(
                        "{} ({enabled_count})",
                        i18n::t("一键加密备份到已启用渠道", "Backup to enabled channels")
                    )
                };
                if kit::button(
                    ui,
                    kit::Btn::new(&backup_lbl)
                        .kind(kit::BtnKind::Primary)
                        .enabled(!busy && enabled_count > 0 && !self.instances.is_empty()),
                )
                .clicked()
                {
                    self.start_backup_all(ctx, false, false);
                }
                ui.add_space(10.0);
                ui.label(RichText::new(i18n::t("恢复策略：", "Restore mode:")).size(FONT_SM).color(MUTED()));
                if let Some(mode) = kit::segmented(
                    ui,
                    "backup-restore-mode",
                    &[i18n::t("合并导入", "Merge"), i18n::t("覆盖还原", "Replace")],
                    usize::from(self.backup_restore_replace),
                ) {
                    self.backup_restore_replace = mode == 1;
                }
            });

            if let Some((msg, ok)) = &self.backup_status {
                ui.add_space(6.0);
                ui.label(
                    RichText::new(msg)
                        .size(FONT_SM)
                        .color(if *ok { OK() } else { ERR() }),
                );
            }
        });
    }

    fn traffic_tab(&mut self, ui: &mut egui::Ui) {
        let w = ui.available_width();
        let p = ui.painter().clone();
        let running = self.active_running();

        let (r, _) = ui.allocate_exact_size(Vec2::new(w, 348.0), Sense::hover());
        card(&p, r);
        txt_bold(&p, Pos2::new(r.left() + 20.0, r.top() + 16.0), Align2::LEFT_TOP, i18n::t("实时网络流量", "Realtime Network Traffic"), FONT_LG, TEXT());

        let (last_rx, last_tx) = *self.history.back().unwrap_or(&(0.0, 0.0));
        let peak = self.history.iter().map(|(a, b)| a.max(*b)).fold(0.0f32, f32::max);

        let legend: [(String, Color32); 3] = [
            (format!("↓ {}", service::format_speed(last_rx)), RX()),
            (format!("↑ {}", service::format_speed(last_tx)), TX()),
            (format!("{} {}", i18n::t("峰值", "Peak"), service::format_speed(peak)), WARN()),
        ];
        let mut x = r.right() - 20.0;
        for (label, col) in legend.iter().rev() {
            let lw = text_w(label, FONT_SM) + 24.0;
            x -= lw;
            p.rect_filled(Rect::from_min_size(Pos2::new(x, r.top() + 15.0), Vec2::new(lw, 22.0)), CornerRadius::same(11), col.gamma_multiply(0.14));
            p.circle_filled(Pos2::new(x + 10.0, r.top() + 26.0), 3.0, *col);
            txt_bold(&p, Pos2::new(x + 18.0, r.top() + 26.0), Align2::LEFT_CENTER, label, FONT_SM, *col);
            x -= 6.0;
        }

        let plot = Rect::from_min_max(Pos2::new(r.left() + 78.0, r.top() + 58.0), Pos2::new(r.right() - 20.0, r.bottom() - 40.0));
        let max = nice_speed_max(peak);
        for i in 0..=4 {
            let frac = i as f32 / 4.0;
            let y = plot.bottom() - plot.height() * frac;
            p.hline(plot.x_range(), y, Stroke::new(1.0, line_soft()));
            mono(&p, Pos2::new(plot.left() - 8.0, y), Align2::RIGHT_CENTER, service::format_speed(max * frac), FONT_XS, MUTED());
        }

        if !running {
            txt(&p, Pos2::new(plot.center().x, plot.center().y), Align2::CENTER_CENTER, i18n::t("网络未运行", "Network stopped"), FONT_BASE, DIM());
        } else {
            let n = self.history.len();
            if n >= 2 {
                let step = plot.width() / (n - 1) as f32;
                let mut rx_pts = Vec::with_capacity(n);
                let mut tx_pts = Vec::with_capacity(n);
                for (i, (rx, tx)) in self.history.iter().enumerate() {
                    let x = plot.left() + step * i as f32;
                    rx_pts.push(Pos2::new(x, plot.bottom() - (rx / max).clamp(0.0, 1.0) * plot.height()));
                    tx_pts.push(Pos2::new(x, plot.bottom() - (tx / max).clamp(0.0, 1.0) * plot.height()));
                }
                let clamp_y = |q: Pos2| Pos2::new(q.x, q.y.clamp(plot.top(), plot.bottom()));
                let rx_curve: Vec<Pos2> = smooth_curve(&rx_pts, 10).into_iter().map(clamp_y).collect();
                let tx_curve: Vec<Pos2> = smooth_curve(&tx_pts, 10).into_iter().map(clamp_y).collect();
                fill_under(&p, &rx_curve, plot.bottom(), RX());
                fill_under(&p, &tx_curve, plot.bottom(), TX());
                for seg in rx_curve.windows(2) {
                    p.line_segment([seg[0], seg[1]], Stroke::new(2.0, RX()));
                }
                for seg in tx_curve.windows(2) {
                    p.line_segment([seg[0], seg[1]], Stroke::new(1.6, TX().gamma_multiply(0.92)));
                }
                if let Some(last) = rx_pts.last() {
                    p.circle_filled(*last, 6.0, RX().gamma_multiply(0.24));
                    p.circle_filled(*last, 3.5, RX());
                }
                if let Some(last) = tx_pts.last() {
                    p.circle_filled(*last, 5.5, TX().gamma_multiply(0.24));
                    p.circle_filled(*last, 3.0, TX());
                }

                // Interactive hover crosshair & floating tooltip
                if let Some(hover_pos) = ui.input(|i| i.pointer.hover_pos()) {
                    if plot.contains(hover_pos) {
                        let idx = (((hover_pos.x - plot.left()) / step).round() as isize)
                            .clamp(0, (n - 1) as isize) as usize;
                        if let Some((hrx, htx)) = self.history.get(idx) {
                            let hx = rx_pts[idx].x;
                            p.vline(hx, plot.y_range(), Stroke::new(1.0, ACCENT().gamma_multiply(0.45)));
                            p.circle_filled(rx_pts[idx], 5.5, RX().gamma_multiply(0.28));
                            p.circle_filled(rx_pts[idx], 3.2, RX());
                            p.circle_filled(tx_pts[idx], 5.0, TX().gamma_multiply(0.28));
                            p.circle_filled(tx_pts[idx], 3.0, TX());

                            let secs_ago = n.saturating_sub(1 + idx);
                            let time_lbl = if secs_ago == 0 {
                                i18n::t("现在", "Now").to_owned()
                            } else if i18n::is_en() {
                                format!("-{secs_ago}s")
                            } else {
                                format!("{secs_ago} 秒前")
                            };
                            let rx_lbl = format!("↓ {}", service::format_speed(*hrx));
                            let tx_lbl = format!("↑ {}", service::format_speed(*htx));
                            let tip_w = text_w(&rx_lbl, FONT_SM)
                                .max(text_w(&tx_lbl, FONT_SM))
                                .max(text_w(&time_lbl, FONT_XS))
                                + 28.0;
                            let tip_h = 58.0;
                            let tip_x = if hx + 12.0 + tip_w <= plot.right() {
                                hx + 12.0
                            } else {
                                (hx - 12.0 - tip_w).max(plot.left())
                            };
                            let tip_y = (hover_pos.y - tip_h * 0.5)
                                .clamp(plot.top() + 4.0, plot.bottom() - tip_h - 4.0);
                            let tip_r = Rect::from_min_size(Pos2::new(tip_x, tip_y), Vec2::new(tip_w, tip_h));
                            p.rect_filled(
                                tip_r.translate(Vec2::new(0.0, 2.0)),
                                CornerRadius::same(RADIUS),
                                Color32::from_black_alpha(if is_light() { 20 } else { 52 }),
                            );
                            p.rect_filled(tip_r, CornerRadius::same(RADIUS), CARD_HI());
                            p.rect_stroke(tip_r, CornerRadius::same(RADIUS), Stroke::new(1.0, HOVER_STROKE()), StrokeKind::Inside);
                            txt(&p, Pos2::new(tip_r.left() + 10.0, tip_r.top() + 7.0), Align2::LEFT_TOP, time_lbl, FONT_XS, DIM());
                            txt_bold(&p, Pos2::new(tip_r.left() + 10.0, tip_r.top() + 23.0), Align2::LEFT_TOP, rx_lbl, FONT_SM, RX());
                            txt_bold(&p, Pos2::new(tip_r.left() + 10.0, tip_r.top() + 39.0), Align2::LEFT_TOP, tx_lbl, FONT_SM, TX());
                        }
                    }
                }
            }
        }

        txt(&p, Pos2::new(plot.left(), plot.bottom() + 10.0), Align2::LEFT_TOP, i18n::t("60 秒前", "60s ago"), FONT_XS, DIM());
        txt(&p, Pos2::new(plot.right(), plot.bottom() + 10.0), Align2::RIGHT_TOP, i18n::t("现在", "Now"), FONT_XS, DIM());

        ui.add_space(12.0);
        let gap = GAP;
        let cw = (w - gap * 3.0) / 4.0;
        let (srow, _) = ui.allocate_exact_size(Vec2::new(w, 84.0), Sense::hover());
        let stats: [(&str, String, Color32); 4] = [
            (i18n::t("当前下行", "Download"), service::format_speed(last_rx), RX()),
            (i18n::t("当前上行", "Upload"), service::format_speed(last_tx), TX()),
            (i18n::t("近 60 秒峰值", "60s Peak"), service::format_speed(peak), WARN()),
            (
                i18n::t("本次累计", "Session Total"),
                service::format_bytes(self.session_rx + self.session_tx),
                TEXT(),
            ),
        ];
        for (i, (title, value, col)) in stats.iter().enumerate() {
            let r = Rect::from_min_size(Pos2::new(srow.left() + i as f32 * (cw + gap), srow.top()), Vec2::new(cw, 84.0));
            card(&p, r);
            p.rect_filled(
                Rect::from_min_size(Pos2::new(r.left() + 1.0, r.top() + 16.0), Vec2::new(3.0, r.height() - 32.0)),
                CornerRadius::same(2),
                if *col == TEXT() { ACCENT() } else { *col },
            );
            txt(&p, Pos2::new(r.left() + 16.0, r.top() + 15.0), Align2::LEFT_TOP, *title, FONT_SM, MUTED());
            txt_bold(&p, Pos2::new(r.left() + 16.0, r.top() + 40.0), Align2::LEFT_TOP, value, FONT_XL, *col);
        }
        txt(
            &p,
            Pos2::new(srow.left(), srow.bottom() + 10.0),
            Align2::LEFT_TOP,
            i18n::t(
                "累计流量按本次网络连接统计，客户端重启后继续累加；折线为最近 60 秒速率",
                "Session totals persist across UI restarts; chart displays the last 60 seconds of throughput.",
            ),
            FONT_XS,
            DIM(),
        );
        ui.add_space(24.0);
    }

    fn config_tab(&mut self, ui: &mut egui::Ui) {
        let Some(inst) = self.active_instance().cloned() else {
            let p = ui.painter().clone();
            self.empty_state(ui, &p, "未选择网络", "选择左侧网络后编辑配置", None);
            return;
        };
        if !inst.is_web_managed() && inst.config_toml.is_empty() {
            let p = ui.painter().clone();
            self.empty_state(
                ui,
                &p,
                "配置不可用",
                "服务端没有返回该实例的配置内容",
                None,
            );
            return;
        }

        let ctx = ui.ctx().clone();
        let mut cfg = self.config.clone();
        let mut instance_name = self.instance_name.clone();
        let mut rpc_text = self.rpc_port_text.clone();
        let mut auto_start = self.auto_start;
        let mut remote = self.remote_manage;
        let mut whitelist = self.whitelist_text.clone();
        let mut level = self.console_level.clone();
        let mut web_managed = self.web_managed;
        let mut config_server_text = self.config_server_text.clone();
        let mut machine_id_text = self.machine_id_text.clone();
        let mut copy_machine_id = false;
        let mut show_advanced = self.show_advanced;
        let mut secret_visible = self.secret_visible;
        let mut changed = false;
        let mut open_picker = false;
        let mut toml_open = self.toml_open;
        let mut toml_draft = if self.toml_editor.is_empty() {
            config::encode_with_extras(&cfg, &self.toml_extra, true)
        } else {
            self.toml_editor.clone()
        };
        let mut toml_extra = self.toml_extra.clone();
        let mut toml_error = self.toml_error.clone();
        let mut toml_edited = false;
        let mut copy_vip = false;
        let mut copy_remote = false;
        let mut clipboard_clicked = false;
        let mut save_clicked = false;
        let mut reset_clicked = false;
        let mut clone_clicked = false;
        let mut delete_clicked = false;
        let mut copy_clicked = false;
        let vip_now = self.display_ip();
        let remote_port = rpc_text.trim().parse::<u16>().unwrap_or(0);

        if let Some(err) = self.config_error.clone() {
            card_frame().show(ui, |ui| {
                ui.label(RichText::new("配置解析失败").size(FONT_BODY).color(ERR()));
                ui.label(RichText::new(err).size(FONT_SM).color(MUTED()));
                ui.label(
                    RichText::new("可点击「重置」重新读取服务端保存的配置。")
                        .size(FONT_SM)
                        .color(DIM()),
                );
            });
            ui.add_space(8.0);
        }

        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(i18n::t("实例配置", "Instance Configuration")).size(FONT_LG).strong().color(TEXT()));
                if self.config_dirty {
                    ui.add_space(2.0);
                    kit::chip(ui, i18n::t("未保存", "Unsaved"), WARN(), WARN().gamma_multiply(0.14));
                }
                if let Some(busy) = self.busy {
                    ui.add_space(2.0);
                    ui.label(RichText::new(busy).size(FONT_SM).color(MUTED()));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if kit::button(
                        ui,
                        kit::Btn::new(i18n::t("保存配置", "Save"))
                            .kind(kit::BtnKind::Primary)
                            .width(80.0),
                    )
                    .clicked()
                    {
                        save_clicked = true;
                    }
                    ui.add_space(6.0);
                    if !web_managed {
                        if kit::button(
                            ui,
                            kit::Btn::new(i18n::t("复制", "Copy"))
                                .width(52.0)
                                .tip(i18n::t("复制当前配置 TOML 到剪贴板", "Copy TOML config to clipboard")),
                        )
                        .clicked()
                        {
                            copy_clicked = true;
                        }
                        if kit::button(
                            ui,
                            kit::Btn::new(i18n::t("导入", "Import"))
                                .width(56.0)
                                .tip(i18n::t("读取剪贴板中的 TOML 并填入表单", "Import TOML from clipboard")),
                        )
                        .clicked()
                        {
                            clipboard_clicked = true;
                        }
                    }
                    if kit::button(
                        ui,
                        kit::Btn::new(i18n::t("重置", "Reset"))
                            .width(52.0)
                            .tip(i18n::t("丢弃修改，恢复服务端保存的配置", "Discard edits and reload saved config")),
                    )
                    .clicked()
                    {
                        reset_clicked = true;
                    }
                    ui.add_space(6.0);
                    if kit::button(
                        ui,
                        kit::Btn::new(i18n::t("删除", "Delete"))
                            .kind(kit::BtnKind::Danger)
                            .width(56.0)
                            .tip(i18n::t("移除当前实例及其本地配置", "Remove this network instance")),
                    )
                    .clicked()
                    {
                        delete_clicked = true;
                    }
                    if kit::button(
                        ui,
                        kit::Btn::new(i18n::t("克隆", "Clone"))
                            .kind(kit::BtnKind::Ghost)
                            .width(52.0)
                            .tip(i18n::t("以当前配置创建一个新实例", "Duplicate this network")),
                    )
                    .clicked()
                    {
                        clone_clicked = true;
                    }
                });
            });

            section_title(ui, i18n::t("基本信息", "Basic Settings"));
            ui.horizontal(|ui| {
                form_label(ui, i18n::t("配置来源", "Config Source"));
                let mode_idx = if web_managed { 1 } else { 0 };
                if let Some(picked) = kit::segmented(
                    ui,
                    "config-source-mode",
                    &[
                        i18n::t("本地配置", "Local TOML"),
                        i18n::t("Web 服务端托管", "Web Config Server"),
                    ],
                    mode_idx,
                ) {
                    web_managed = picked == 1;
                    changed = true;
                }
            });
            changed |= text_row(ui, i18n::t("实例名称", "Instance Name"), &mut instance_name, i18n::t("用于区分多个网络实例", "Display name for this network"));
            if web_managed {
                changed |= text_row(
                    ui,
                    i18n::t("Web 服务端", "Config Server"),
                    &mut config_server_text,
                    i18n::t("例如 udp://127.0.0.1:22020/admin 或用户名", "e.g. udp://127.0.0.1:22020/admin or username"),
                );
                ui.horizontal(|ui| {
                    form_label(ui, i18n::t("设备标识", "Machine ID"));
                    let w = (ui.available_width() - 62.0).max(120.0);
                    changed |= ui
                        .add_sized(
                            [w, FORM_ROW_H],
                            egui::TextEdit::singleline(&mut machine_id_text).hint_text(&inst.id),
                        )
                        .changed();
                    if kit::button(
                        ui,
                        kit::Btn::new(i18n::t("复制", "Copy")).width(56.0),
                    )
                    .clicked()
                    {
                        copy_machine_id = true;
                    }
                });
                ui.horizontal(|ui| {
                    ui.add_space(FORM_LABEL_W);
                    ui.label(
                        RichText::new(i18n::t(
                            "由 EasyTier Web 控制台动态下发网络名称、虚拟 IP、节点与路由；留空设备标识时默认使用实例 ID。",
                            "Networks, IPs, peers, and routes are pushed by the EasyTier Web console; blank Machine ID defaults to Instance ID.",
                        ))
                        .size(FONT_XS)
                        .color(DIM()),
                    );
                });
            } else {
            changed |= text_row(ui, i18n::t("网络名称", "Network Name"), &mut cfg.network_name, i18n::t("同一网络名称 + 密钥才能互联", "Peers must share the same network name & secret"));

            ui.horizontal(|ui| {
                form_label(ui, i18n::t("网络密钥", "Network Secret"));
                let w = (ui.available_width() - 56.0).max(120.0);
                changed |= ui
                    .add_sized(
                        [w, FORM_ROW_H],
                        egui::TextEdit::singleline(&mut cfg.network_secret)
                            .password(!secret_visible)
                            .hint_text(i18n::t("用于验证节点归属", "Shared network secret")),
                    )
                    .changed();
                if kit::button(
                    ui,
                    kit::Btn::new(if secret_visible { i18n::t("隐藏", "Hide") } else { i18n::t("显示", "Show") }).width(50.0),
                )
                .clicked()
                {
                    secret_visible = !secret_visible;
                }
            });
            changed |= text_row(ui, i18n::t("主机名", "Hostname"), &mut cfg.hostname, i18n::t("本机在虚拟网中的名称", "Display hostname on the virtual network"));

            section_title(ui, i18n::t("组网与地址", "Networking & Address"));
            ui.horizontal(|ui| {
                form_label(ui, i18n::t("组网方式", "Mode"));
                let method = if cfg.networking_method == 2 { 1 } else { 0 };
                if let Some(picked) =
                    kit::segmented(ui, "config-method", &[i18n::t("指定节点", "Peers"), i18n::t("独立网络", "Standalone")], method)
                {
                    cfg.networking_method = if picked == 1 { 2 } else { 1 };
                    changed = true;
                }
                ui.add_space(6.0);
                ui.label(
                    RichText::new(if cfg.networking_method == 2 {
                        i18n::t("仅监听，其他节点主动接入", "Listen only; wait for incoming peers")
                    } else {
                        i18n::t("主动连接公共服务器或指定节点", "Connect to public servers or specified peers")
                    })
                    .size(FONT_XS)
                    .color(DIM()),
                );
            });
            if cfg.networking_method != 2 {
                let toggle = if self.peer_urls_open { i18n::t("收起", "Collapse") } else { i18n::t("展开", "Expand") };
                ui.horizontal(|ui| {
                    ui.add_space(FORM_LABEL_W);
                    let chevron = if self.peer_urls_open {
                        icons::Icon::ChevronRight
                    } else {
                        icons::Icon::ChevronDown
                    };
                    let label = format!(
                        "{} {} · {toggle}",
                        i18n::t("公共服务器", "Peer Nodes"),
                        cfg.peer_urls.len()
                    );
                    if kit::button(
                        ui,
                        kit::Btn::new(&label)
                            .kind(kit::BtnKind::Ghost)
                            .icon(chevron)
                            .height(CONTROL_H_SM),
                    )
                    .clicked()
                    {
                        self.peer_urls_open = !self.peer_urls_open;
                    }
                    if kit::button(ui, kit::Btn::new(i18n::t("浏览公共节点", "Browse Public Nodes")).height(CONTROL_H_SM))
                        .clicked()
                    {
                        open_picker = true;
                    }
                });
                if self.peer_urls_open {
                    ui.horizontal(|ui| {
                        ui.add_space(FORM_LABEL_W);
                        ui.vertical(|ui| {
                            changed |= string_list(
                                ui,
                                &mut cfg.peer_urls,
                                "tcp://192.168.1.10:11010",
                            );
                        });
                    });
                }
            }

            ui.horizontal(|ui| {
                form_label(ui, i18n::t("虚拟 IPv4", "Virtual IPv4"));
                let w = (ui.available_width() - 218.0).max(110.0);
                changed |= ui
                    .add_sized(
                        [w, FORM_ROW_H],
                        egui::TextEdit::singleline(&mut cfg.virtual_ipv4)
                            .interactive(!cfg.dhcp)
                            .hint_text(if cfg.dhcp {
                                i18n::t("由 DHCP 自动分配", "Assigned automatically by DHCP")
                            } else {
                                "10.126.126.1"
                            }),
                    )
                    .changed();
                ui.label(RichText::new("/").size(FONT_BASE).color(DIM()));
                changed |= ui
                    .add_sized(
                        [52.0, FORM_ROW_H],
                        egui::DragValue::new(&mut cfg.network_length)
                            .range(1..=32)
                            .speed(1.0),
                    )
                    .changed();
                ui.add_space(6.0);
                if kit::switch(ui, cfg.dhcp) {
                    cfg.dhcp = !cfg.dhcp;
                    changed = true;
                }
                ui.label(RichText::new("DHCP").size(FONT_SM).color(MUTED()));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if kit::button(
                        ui,
                        kit::Btn::new(i18n::t("复制", "Copy"))
                            .kind(kit::BtnKind::Ghost)
                            .icon(icons::Icon::Copy)
                            .height(CONTROL_H_SM)
                            .tip(i18n::t("复制当前实际虚拟 IP", "Copy current virtual IP")),
                    )
                    .clicked()
                    {
                        copy_vip = true;
                    }
                });
            });
            }

            section_title(ui, i18n::t("实例与运行", "Runtime & Service"));
            ui.horizontal(|ui| {
                form_label(ui, i18n::t("RPC 端口", "RPC Port"));
                changed |= ui
                    .add_sized(
                        [96.0, FORM_ROW_H],
                        egui::TextEdit::singleline(&mut rpc_text).hint_text("15888"),
                    )
                    .changed();
                ui.add_space(6.0);
                ui.label(RichText::new(i18n::t("远程管理门户端口", "Local / remote RPC portal port")).size(FONT_XS).color(DIM()));
            });
            ui.horizontal(|ui| {
                form_label(ui, i18n::t("开机自启", "Auto-Start"));
                if kit::switch(ui, auto_start) {
                    auto_start = !auto_start;
                    changed = true;
                }
                ui.add_space(6.0);
                ui.label(
                    RichText::new(i18n::t("随系统启动自动运行该网络", "Start this network automatically on boot"))
                        .size(FONT_XS)
                        .color(DIM()),
                );
            });
            ui.horizontal(|ui| {
                form_label(ui, i18n::t("远程管理", "Remote RPC"));
                if kit::switch(ui, remote) {
                    remote = !remote;
                    if remote && whitelist.trim().is_empty() {
                        if let Some(cidr) = network_cidr(&cfg.virtual_ipv4, cfg.network_length) {
                            whitelist = cidr;
                        }
                    }
                    changed = true;
                }
                ui.add_space(6.0);
                ui.label(
                    RichText::new(i18n::t("通过虚拟网访问本机 RPC 门户", "Allow accessing RPC portal over virtual LAN"))
                        .size(FONT_XS)
                        .color(DIM()),
                );
            });
            if remote {
                changed |= text_row(
                    ui,
                    i18n::t("RPC 白名单", "RPC Whitelist"),
                    &mut whitelist,
                    i18n::t("EasyTier 虚拟网段，如 10.126.126.0/24（逗号分隔）", "Allowed CIDRs, e.g. 10.126.126.0/24 (comma-separated)"),
                );
                ui.horizontal(|ui| {
                    ui.add_space(FORM_LABEL_W);
                    if !vip_now.is_empty() && remote_port > 0 {
                        ui.label(
                            RichText::new(format!("{}{vip_now}:{remote_port}", i18n::t("远端 RPC 地址：", "Remote RPC: ")))
                                .size(FONT_SM)
                                .color(MUTED()),
                        );
                        if kit::button(
                            ui,
                            kit::Btn::new(i18n::t("复制", "Copy"))
                                .kind(kit::BtnKind::Ghost)
                                .icon(icons::Icon::Copy)
                                .height(CONTROL_H_SM)
                                .tip(i18n::t("复制远端可访问的 RPC 地址", "Copy remote RPC address")),
                        )
                        .clicked()
                        {
                            copy_remote = true;
                        }
                    } else {
                        ui.label(
                            RichText::new(i18n::t("启动网络获取虚拟 IP 后，远端可用 虚拟IP:RPC端口 访问", "Start network to obtain Virtual IP for remote RPC"))
                                .size(FONT_XS)
                                .color(DIM()),
                        );
                    }
                });
                ui.horizontal(|ui| {
                    ui.add_space(FORM_LABEL_W);
                    ui.label(
                        RichText::new(i18n::t(
                            "门户监听 0.0.0.0，仅白名单网段可访问；修改后需保存并重启网络生效。",
                            "Listens on 0.0.0.0 for whitelisted CIDRs only; save and restart network to apply.",
                        ))
                        .size(FONT_XS)
                        .color(DIM()),
                    );
                });
            }
            ui.horizontal(|ui| {
                form_label(ui, i18n::t("内核日志", "Core Log Level"));
                let levels = [
                    (i18n::t("默认", "Default"), ""),
                    ("off", "off"),
                    ("error", "error"),
                    ("warn", "warn"),
                    ("info", "info"),
                    ("debug", "debug"),
                    ("trace", "trace"),
                ];
                let labels: Vec<&str> = levels.iter().map(|(label, _)| *label).collect();
                let selected = levels
                    .iter()
                    .position(|(_, value)| value == &level.as_str())
                    .unwrap_or(0);
                if let Some(picked) =
                    kit::segmented(ui, "config-console-level", &labels, selected)
                {
                    level = levels[picked].1.to_owned();
                    changed = true;
                }
            });
        });

        if !web_managed {
        ui.add_space(10.0);
        ui.vertical_centered(|ui| {
            if ui
                .add(
                    egui::Button::new(
                        RichText::new(if show_advanced {
                            i18n::t("收起高级设置", "Hide Advanced Settings")
                        } else {
                            i18n::t("展开高级设置", "Show Advanced Settings")
                        })
                        .size(FONT_SM)
                        .color(MUTED()),
                    )
                    .frame(false),
                )
                .clicked()
            {
                show_advanced = !show_advanced;
            }
        });

        if show_advanced {
            ui.add_space(8.0);
            card_frame().show(ui, |ui| {
                ui.label(RichText::new(i18n::t("监听与转发", "Listeners & Forwarding")).size(FONT_LG).strong().color(TEXT()));
                ui.add_space(6.0);
                ui.label(RichText::new(i18n::t("监听器", "Listeners")).size(FONT_SM).color(MUTED()));
                changed |= string_list(ui, &mut cfg.listener_urls, "tcp://0.0.0.0:11010");
                ui.add_space(6.0);
                ui.label(
                    RichText::new(i18n::t("映射监听器（公网地址/NAT 场景，可留空）", "Mapped Listeners (optional, for public IP / NAT)"))
                        .size(FONT_SM)
                        .color(MUTED()),
                );
                changed |= string_list(ui, &mut cfg.mapped_listeners, "tcp://1.2.3.4:11223");

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    changed |= opt_toggle_row(ui, i18n::t("SOCKS5 服务器", "SOCKS5 Server"), &mut cfg.enable_socks5);
                    if cfg.enable_socks5 == Some(true) {
                        ui.add_space(8.0);
                        changed |= ui
                            .add_sized(
                                [84.0, FORM_ROW_H],
                                egui::DragValue::new(&mut cfg.socks5_port)
                                    .range(1..=65535)
                                    .speed(1.0),
                            )
                            .changed();
                    }
                });
                ui.horizontal(|ui| {
                    if bool_toggle_row(ui, i18n::t("VPN 门户（WireGuard）", "VPN Portal (WireGuard)"), &mut cfg.enable_vpn_portal) {
                        changed = true;
                    }
                    if cfg.enable_vpn_portal {
                        ui.add_space(8.0);
                        changed |= ui
                            .add_sized(
                                [84.0, FORM_ROW_H],
                                egui::DragValue::new(&mut cfg.vpn_portal_listen_port)
                                    .range(1..=65535)
                                    .speed(1.0),
                            )
                            .changed();
                    }
                });
                if cfg.enable_vpn_portal {
                    changed |= text_row(
                        ui,
                        i18n::t("客户端网段", "Client Subnet"),
                        &mut cfg.vpn_portal_client_network_addr,
                        "10.14.14.0",
                    );
                    ui.horizontal(|ui| {
                        form_label(ui, i18n::t("网段前缀", "Prefix Len"));
                        changed |= ui
                            .add_sized(
                                [52.0, FORM_ROW_H],
                                egui::DragValue::new(&mut cfg.vpn_portal_client_network_len)
                                    .range(1..=32)
                                    .speed(1.0),
                            )
                            .changed();
                    });
                }

                ui.add_space(8.0);
                ui.label(RichText::new(i18n::t("端口转发", "Port Forwards")).size(FONT_SM).color(MUTED()));
                changed |= port_forwards_editor(ui, &mut cfg.port_forwards);
            });

            ui.add_space(8.0);
            card_frame().show(ui, |ui| {
                ui.label(RichText::new(i18n::t("路由与子网", "Routes & Subnets")).size(FONT_LG).strong().color(TEXT()));
                ui.add_space(6.0);
                ui.label(RichText::new(i18n::t("子网代理", "Proxy CIDRs")).size(FONT_SM).color(MUTED()));
                changed |= string_list(ui, &mut cfg.proxy_cidrs, "10.0.0.0/24");
                ui.add_space(6.0);
                if bool_toggle_row(ui, i18n::t("手动路由", "Manual Routes"), &mut cfg.enable_manual_routes) {
                    changed = true;
                }
                if cfg.enable_manual_routes {
                    changed |= string_list(ui, &mut cfg.routes, "192.168.0.0/16");
                }
                ui.label(RichText::new(i18n::t("出口节点", "Exit Nodes")).size(FONT_SM).color(MUTED()));
                changed |= string_list(ui, &mut cfg.exit_nodes, "10.144.144.1");
                changed |= opt_toggle_row(ui, i18n::t("启用出口节点", "Enable Exit Node"), &mut cfg.enable_exit_node);
                changed |= opt_toggle_row(
                    ui,
                    i18n::t("中继白名单", "Relay Whitelist"),
                    &mut cfg.enable_relay_network_whitelist,
                );
                if cfg.enable_relay_network_whitelist == Some(true) {
                    changed |= string_list(ui, &mut cfg.relay_network_whitelist, "net1");
                }
            });

            ui.add_space(8.0);
            card_frame().show(ui, |ui| {
                ui.label(RichText::new(i18n::t("协议与性能", "Protocols & Performance")).size(FONT_LG).strong().color(TEXT()));
                ui.add_space(6.0);
                ui.columns(2, |cols| {
                    changed |= bool_toggle_row_tip(
                        &mut cols[0],
                        i18n::t("延迟优先", "Latency First"),
                        &mut cfg.latency_first,
                        i18n::t("优先选择延迟最低的路径转发流量，而非默认的最短跳数路径", "Prefer the lowest-latency route instead of fewest hops"),
                    );
                    changed |= opt_toggle_row_tip(
                        &mut cols[1],
                        i18n::t("多线程", "Multi-Thread"),
                        &mut cfg.multi_thread,
                        i18n::t("启用多线程运行时以提升高带宽场景的吞吐性能（默认单线程）", "Enable multi-threaded runtime for higher throughput (single-threaded by default)"),
                    );
                    changed |= opt_toggle_row_tip(
                        &mut cols[0],
                        i18n::t("禁用 P2P", "Disable P2P"),
                        &mut cfg.disable_p2p,
                        i18n::t("禁止节点间直连打洞，所有流量强制通过中继节点转发", "Disable peer-to-peer direct connections; relay all traffic"),
                    );
                    changed |= opt_toggle_row_tip(
                        &mut cols[1],
                        i18n::t("仅 P2P", "P2P Only"),
                        &mut cfg.p2p_only,
                        i18n::t("仅在直连成功时通信，拒绝通过中继服务器转发数据流量", "Communicate only over direct P2P links; disallow relay fallback"),
                    );
                    changed |= opt_toggle_row_tip(
                        &mut cols[0],
                        i18n::t("懒建立 P2P", "Lazy P2P"),
                        &mut cfg.lazy_p2p,
                        i18n::t("仅在两个节点之间实际有流量往来时才按需发起 P2P 打洞，节省连接开销", "Establish P2P connections on demand only when traffic flows between peers"),
                    );
                    changed |= opt_toggle_row_tip(
                        &mut cols[1],
                        i18n::t("需要 P2P", "Need P2P"),
                        &mut cfg.need_p2p,
                        i18n::t("要求节点尝试维护 P2P 连接状态", "Require maintaining P2P connectivity with peers"),
                    );
                    changed |= opt_toggle_row_tip(
                        &mut cols[0],
                        i18n::t("禁用 TCP 打洞", "Disable TCP Punching"),
                        &mut cfg.disable_tcp_hole_punching,
                        i18n::t("关闭 TCP NAT 打洞，仅尝试 UDP 等其他方式建立直连", "Disable TCP NAT hole punching"),
                    );
                    changed |= opt_toggle_row_tip(
                        &mut cols[1],
                        i18n::t("禁用 UDP 打洞", "Disable UDP Punching"),
                        &mut cfg.disable_udp_hole_punching,
                        i18n::t("关闭 UDP NAT 打洞，适用于 UDP 被运营商限速或拦截的网络", "Disable UDP NAT hole punching (useful when UDP is throttled or blocked)"),
                    );
                    changed |= opt_toggle_row_tip(
                        &mut cols[0],
                        i18n::t("禁用对称 NAT 打洞", "Disable Sym NAT Punch"),
                        &mut cfg.disable_sym_hole_punching,
                        i18n::t("关闭针对对称型 NAT（NAT4）的端口预测打洞，避免发送大量探测包", "Disable symmetric NAT (NAT4) port-prediction hole punching"),
                    );
                    changed |= opt_toggle_row_tip(
                        &mut cols[1],
                        i18n::t("禁用 UPnP", "Disable UPnP"),
                        &mut cfg.disable_upnp,
                        i18n::t("不向路由器请求 UPnP 自动端口映射", "Do not request UPnP automatic port mapping from the router"),
                    );
                    changed |= opt_toggle_row_tip(
                        &mut cols[0],
                        i18n::t("KCP 代理", "KCP Proxy"),
                        &mut cfg.enable_kcp_proxy,
                        i18n::t("将虚拟网络内的 TCP 流量转为 KCP 传输，显著改善高丢包/高延迟链路的体验", "Proxy virtual TCP traffic over KCP to improve performance on lossy/high-latency links"),
                    );
                    changed |= opt_toggle_row_tip(
                        &mut cols[1],
                        i18n::t("禁用 KCP 入站", "Disable KCP Input"),
                        &mut cfg.disable_kcp_input,
                        i18n::t("拒绝接收其他节点发往本机的 KCP 代理连接", "Reject incoming KCP-proxied connections from other peers"),
                    );
                    changed |= opt_toggle_row_tip(
                        &mut cols[0],
                        i18n::t("QUIC 代理", "QUIC Proxy"),
                        &mut cfg.enable_quic_proxy,
                        i18n::t("将虚拟网络内的 TCP 流量转为 QUIC 传输，减少队头阻塞并改善弱网表现", "Proxy virtual TCP traffic over QUIC to reduce head-of-line blocking"),
                    );
                    changed |= opt_toggle_row_tip(
                        &mut cols[1],
                        i18n::t("禁用 QUIC 入站", "Disable QUIC Input"),
                        &mut cfg.disable_quic_input,
                        i18n::t("拒绝接收其他节点发往本机的 QUIC 代理连接", "Reject incoming QUIC-proxied connections from other peers"),
                    );
                    changed |= opt_toggle_row_tip(
                        &mut cols[0],
                        i18n::t("使用 smoltcp", "Use smoltcp"),
                        &mut cfg.use_smoltcp,
                        i18n::t("在用户态使用 smoltcp 协议栈处理子网代理与 KCP/QUIC 转发，无需系统内核转发", "Use userspace smoltcp TCP/IP stack for subnet proxy and KCP/QUIC forwarding"),
                    );
                    changed |= opt_toggle_row_tip(
                        &mut cols[1],
                        i18n::t("无 TUN 模式", "No TUN Mode"),
                        &mut cfg.no_tun,
                        i18n::t("不创建虚拟网卡，仅作为中继节点、SOCKS5 代理或端口转发网关运行", "Run without creating a TUN adapter (for relay, SOCKS5, or port forwarding only)"),
                    );
                    changed |= opt_toggle_row_tip(
                        &mut cols[0],
                        i18n::t("绑定物理设备", "Bind Device"),
                        &mut cfg.bind_device,
                        i18n::t("将底层 Socket 绑定到物理网卡，防止流量回环进入虚拟网卡造成路由死循环", "Bind sockets to the physical NIC to prevent routing loops through TUN"),
                    );
                    changed |= opt_toggle_row_tip(
                        &mut cols[1],
                        i18n::t("系统转发", "System Forward"),
                        &mut cfg.proxy_forward_by_system,
                        i18n::t("子网代理流量交由操作系统内核路由表转发，而非 EasyTier 内置 NAT", "Forward subnet proxy packets via OS kernel routing instead of built-in NAT"),
                    );
                    changed |= opt_toggle_row_tip(
                        &mut cols[0],
                        i18n::t("禁用加密", "Disable Encryption"),
                        &mut cfg.disable_encryption,
                        i18n::t("关闭节点间流量加密以换取更高吞吐（仅限可信内网，网络内所有节点需一致）", "Disable traffic encryption for maximum speed (must match all peers)"),
                    );
                    changed |= opt_toggle_row_tip(
                        &mut cols[1],
                        i18n::t("禁用 IPv6", "Disable IPv6"),
                        &mut cfg.disable_ipv6,
                        i18n::t("禁止使用 IPv6 建立节点间连接与传输", "Disable IPv6 transport for peer connections"),
                    );
                    changed |= opt_toggle_row_tip(
                        &mut cols[0],
                        i18n::t("私有模式", "Private Mode"),
                        &mut cfg.enable_private_mode,
                        i18n::t("拒绝与不同网络名称/密钥的节点建立连接，不参与公共网络中继", "Refuse connections from other networks and do not relay foreign traffic"),
                    );
                    changed |= opt_toggle_row_tip(
                        &mut cols[1],
                        i18n::t("转发全部 Peer RPC", "Relay All Peer RPC"),
                        &mut cfg.relay_all_peer_rpc,
                        i18n::t("允许帮其他网络转发控制面 RPC 数据包", "Relay control-plane RPC packets for all peers including foreign networks"),
                    );
                    changed |= opt_toggle_row_tip(
                        &mut cols[0],
                        i18n::t("UDP 广播中继", "UDP Broadcast Relay"),
                        &mut cfg.enable_udp_broadcast_relay,
                        i18n::t("跨虚拟网转发局域网 UDP 广播包（仅 Windows，常用于联机游戏发现房间）", "Relay LAN UDP broadcast packets across the virtual LAN (Windows-only, great for LAN games)"),
                    );
                    changed |= opt_toggle_row_tip(
                        &mut cols[1],
                        "Magic DNS",
                        &mut cfg.enable_magic_dns,
                        i18n::t("启用内置域名解析，可直接通过「主机名.et.net」访问组网内设备（会修改系统 DNS）", "Resolve peer hostnames via built-in DNS (e.g. host.et.net); modifies system DNS"),
                    );
                    changed |= opt_toggle_row_tip(
                        &mut cols[0],
                        i18n::t("优先节点中继", "Prefer Peer Relay"),
                        &mut cfg.prefer_peer_relay,
                        i18n::t("无法直连时优先通过同网内其他对等节点中继，而非公共中继服务器", "Prefer relaying through peers in the same network before falling back to public relays"),
                    );
                    changed |= opt_toggle_row_tip(
                        &mut cols[1],
                        i18n::t("DHCPv6 自动分配", "DHCPv6 Auto"),
                        &mut cfg.dhcpv6,
                        i18n::t("自动为本机分配虚拟 IPv6 地址（EasyTier 2.7.1+ 内核支持，默认关闭）", "Automatically assign a virtual IPv6 address (requires EasyTier 2.7.1+ core)"),
                    );
                    changed |= opt_toggle_row_tip(
                        &mut cols[0],
                        i18n::t("UDP 前向纠错 (FEC)", "UDP FEC (2.7.1+)"),
                        &mut cfg.enable_udp_fec,
                        i18n::t("在丢包/弱网环境下通过冗余修复包直接恢复 UDP 丢包，减少重传延迟抖动（需两端均为 2.7.1+ 内核，会增加少量带宽占用）", "Send UDP forward error correction repair packets to recover lost packets without waiting for retransmission (requires 2.7.1+ on both peers)"),
                    );
                    changed |= opt_toggle_row_tip(
                        &mut cols[1],
                        i18n::t("KCP 启用 FEC", "UDP FEC for KCP"),
                        &mut cfg.enable_udp_fec_kcp,
                        i18n::t("在 KCP 代理连接上同时启用 UDP 前向纠错（需 2.7.1+ 内核）", "Enable UDP FEC on KCP proxy links as well (requires 2.7.1+ core)"),
                    );
                    changed |= opt_toggle_row_tip(
                        &mut cols[0],
                        i18n::t("QUIC 启用 FEC", "UDP FEC for QUIC"),
                        &mut cfg.enable_udp_fec_quic,
                        i18n::t("在 QUIC 代理连接上同时启用 UDP 前向纠错（需 2.7.1+ 内核）", "Enable UDP FEC on QUIC proxy links as well (requires 2.7.1+ core)"),
                    );
                });
                ui.label(
                    RichText::new(i18n::t(
                        "提示：鼠标悬停在任意选项文字上可查看详细说明",
                        "Tip: Hover over any option label to view its explanation",
                    ))
                    .size(FONT_SM)
                    .color(DIM()),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    form_label_tip(
                        ui,
                        i18n::t("默认协议", "Default Proto"),
                        i18n::t("主动连接其他节点时默认使用的底层传输协议（留默认由内核自动选择）", "Default transport protocol when dialing peers (Default lets core decide)"),
                    );
                    let protos = [
                        (i18n::t("默认", "Default"), ""),
                        ("tcp", "tcp"),
                        ("udp", "udp"),
                        ("quic", "quic"),
                        ("wg", "wg"),
                        ("ws", "ws"),
                        ("wss", "wss"),
                    ];
                    let labels: Vec<&str> = protos.iter().map(|(l, _)| *l).collect();
                    let cur = cfg.default_protocol.trim().to_ascii_lowercase();
                    let sel = protos.iter().position(|(_, v)| *v == cur.as_str()).unwrap_or(0);
                    if let Some(picked) = kit::segmented(ui, "cfg-default-proto", &labels, sel) {
                        cfg.default_protocol = protos[picked].1.to_owned();
                        changed = true;
                    }
                });
                ui.horizontal(|ui| {
                    form_label_tip(
                        ui,
                        i18n::t("加密算法", "Encryption"),
                        i18n::t("节点间数据加密算法：默认 aes-gcm；无 AES-NI 的设备可选 chacha20；全网节点需一致", "Cipher for peer traffic (default aes-gcm; chacha20 is faster without AES-NI; must match all peers)"),
                    );
                    let algos = [
                        (i18n::t("默认", "Default"), ""),
                        ("aes-gcm", "aes-gcm"),
                        ("aes-256-gcm", "aes-256-gcm"),
                        ("chacha20", "chacha20"),
                        ("xor", "xor"),
                    ];
                    let labels: Vec<&str> = algos.iter().map(|(l, _)| *l).collect();
                    let cur = cfg.encryption_algorithm.trim().to_ascii_lowercase();
                    let sel = algos.iter().position(|(_, v)| *v == cur.as_str()).unwrap_or(0);
                    if let Some(picked) = kit::segmented(ui, "cfg-enc-algo", &labels, sel) {
                        cfg.encryption_algorithm = algos[picked].1.to_owned();
                        changed = true;
                    }
                });
                ui.horizontal(|ui| {
                    form_label_tip(
                        ui,
                        i18n::t("数据压缩", "Compression"),
                        i18n::t("对传输数据包进行实时压缩：Zstd 压缩率更高；LZO（2.7.1+）延迟更低、CPU 占用更小", "Compress transit packets: Zstd gives higher ratio; LZO (2.7.1+) offers lower latency and CPU cost"),
                    );
                    let comps = [
                        (i18n::t("无", "None"), ""),
                        ("Zstd", "Zstd"),
                        ("LZO (2.7.1+)", "Lzo"),
                    ];
                    let labels: Vec<&str> = comps.iter().map(|(l, _)| *l).collect();
                    let sel = match cfg.data_compress_algo.trim().to_ascii_lowercase().as_str() {
                        "zstd" => 1,
                        "lzo" => 2,
                        _ => 0,
                    };
                    if let Some(picked) = kit::segmented(ui, "cfg-compress-algo", &labels, sel) {
                        cfg.data_compress_algo = comps[picked].1.to_owned();
                        changed = true;
                    }
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    form_label_tip(
                        ui,
                        i18n::t("线程数", "Thread Count"),
                        i18n::t("多线程运行时使用的工作线程数（需先开启上方「多线程」开关，建议设为 2~4）", "Worker thread count when Multi-Thread is enabled (0 = default)"),
                    );
                    let mut threads = cfg.multi_thread_count.unwrap_or(0);
                    if ui
                        .add_sized(
                            [90.0, FORM_ROW_H],
                            egui::DragValue::new(&mut threads).range(0..=64).speed(1.0),
                        )
                        .changed()
                    {
                        cfg.multi_thread_count = if threads == 0 { None } else { Some(threads) };
                        changed = true;
                    }
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(i18n::t("0 = 默认（开启多线程后生效）", "0 = Default (requires Multi-Thread)"))
                            .size(FONT_XS)
                            .color(DIM()),
                    );
                });
                ui.horizontal(|ui| {
                    form_label_tip(
                        ui,
                        "MTU",
                        i18n::t("虚拟网卡最大传输单元（字节）。跨公网或 PPPoE 拨号出现分片丢包时可适当调小（如 1360）", "Virtual NIC Maximum Transmission Unit in bytes (lower e.g. 1360 if experiencing fragmentation)"),
                    );
                    let mut mtu = cfg.mtu.unwrap_or(0);
                    if ui
                        .add_sized(
                            [90.0, FORM_ROW_H],
                            egui::DragValue::new(&mut mtu).range(0..=9000).speed(1.0),
                        )
                        .changed()
                    {
                        cfg.mtu = if mtu == 0 { None } else { Some(mtu) };
                        changed = true;
                    }
                    ui.add_space(6.0);
                    ui.label(RichText::new(i18n::t("0 = 内核默认", "0 = Core default")).size(FONT_XS).color(DIM()));
                });
                ui.horizontal(|ui| {
                    form_label_tip(
                        ui,
                        i18n::t("入站限速 B/s", "Recv Limit B/s"),
                        i18n::t("限制当前网络实例的最大接收速率（单位：字节/秒，0 表示不限速）", "Cap inbound receive throughput for this instance in bytes/sec (0 = unlimited)"),
                    );
                    let mut limit = cfg.instance_recv_bps_limit.unwrap_or(0);
                    if ui
                        .add_sized(
                            [130.0, FORM_ROW_H],
                            egui::DragValue::new(&mut limit)
                                .range(0..=1_000_000_000u64)
                                .speed(1024.0),
                        )
                        .changed()
                    {
                        cfg.instance_recv_bps_limit = if limit == 0 { None } else { Some(limit) };
                        changed = true;
                    }
                    ui.add_space(6.0);
                    ui.label(RichText::new(i18n::t("0 = 不限速", "0 = Unlimited")).size(FONT_XS).color(DIM()));
                });
                ui.horizontal(|ui| {
                    form_label_tip(
                        ui,
                        i18n::t("中继限速 B/s", "Relay Limit B/s"),
                        i18n::t("作为共享节点替其他网络转发中继流量时的速率上限（单位：字节/秒，0 表示不限速）", "Cap bandwidth when relaying traffic for foreign networks in bytes/sec (0 = unlimited)"),
                    );
                    let mut flimit = cfg.foreign_relay_bps_limit.unwrap_or(0);
                    if ui
                        .add_sized(
                            [130.0, FORM_ROW_H],
                            egui::DragValue::new(&mut flimit)
                                .range(0..=1_000_000_000u64)
                                .speed(1024.0),
                        )
                        .changed()
                    {
                        cfg.foreign_relay_bps_limit = if flimit == 0 { None } else { Some(flimit) };
                        changed = true;
                    }
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(i18n::t("0 = 不限速（限制替外部网络中继速率）", "0 = Unlimited (foreign relay cap)"))
                            .size(FONT_XS)
                            .color(DIM()),
                    );
                });
                changed |= text_row(ui, i18n::t("TUN 接口名", "TUN Device"), &mut cfg.dev_name, i18n::t("留空自动生成", "Leave empty for auto"));
                changed |= text_row(ui, i18n::t("凭据文件", "Credential File"), &mut cfg.credential_file, i18n::t("留空使用默认", "Leave empty for default"));
                ui.add_space(6.0);
                ui.label(
                    RichText::new(i18n::t("自定义 STUN 服务器（留空使用内置默认）", "Custom STUN Servers (empty = built-in default)"))
                        .size(FONT_SM)
                        .color(MUTED()),
                );
                changed |= string_list(ui, &mut cfg.stun_servers, "stun.miwifi.com:3478");
                ui.label(
                    RichText::new(i18n::t("自定义 TCP STUN 服务器（2.7.0+，留空使用默认）", "Custom TCP STUN Servers (2.7.0+, empty = default)"))
                        .size(FONT_SM)
                        .color(MUTED()),
                );
                changed |= string_list(ui, &mut cfg.tcp_stun_servers, "stun.miwifi.com:3478");
            });

            ui.add_space(8.0);
            card_frame().show(ui, |ui| {
                changed |= acl_editor(ui, &mut cfg.acl);
            });
        }

        ui.add_space(10.0);
        ui.vertical_centered(|ui| {
            if ui
                .add(
                    egui::Button::new(
                        RichText::new(if toml_open {
                            i18n::t("收起 TOML 源码", "Hide TOML Source")
                        } else {
                            i18n::t("查看 / 编辑 TOML", "View / Edit TOML")
                        })
                        .size(FONT_SM)
                        .color(MUTED()),
                    )
                    .frame(false),
                )
                .on_hover_text(i18n::t("直接粘贴完整 TOML，编辑后自动同步到表单", "Edit raw TOML directly; changes sync back to the form"))
                .clicked()
            {
                toml_open = !toml_open;
                if !toml_open && toml_error.is_some() {
                    toml_error = None;
                    toml_draft = config::encode_with_extras(&cfg, &toml_extra, true);
                    toml_edited = true;
                }
            }
        });

        if toml_open {
            ui.add_space(8.0);
            card_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(i18n::t("TOML 源码", "TOML Source")).size(FONT_LG).strong().color(TEXT()));
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(i18n::t(
                            "编辑后自动同步到上方表单；高级设置未覆盖的参数会原样保留",
                            "Syncs to the form automatically; extra keys are preserved",
                        ))
                        .size(FONT_XS)
                        .color(DIM()),
                    );
                });
                ui.add_space(6.0);
                let editor = egui::TextEdit::multiline(&mut toml_draft)
                    .code_editor()
                    .desired_rows(16)
                    .desired_width(f32::INFINITY)
                    .hint_text(i18n::t("在此粘贴或编辑完整 TOML", "Paste or edit TOML here"));
                let resp = ui.add(editor);
                if resp.changed() {
                    toml_edited = true;
                    match apply_toml_draft(&toml_draft, &inst.id, &mut cfg) {
                        Ok(extra) => {
                            toml_extra = extra;
                            toml_error = None;
                            changed = true;
                        }
                        Err(e) => toml_error = Some(e),
                    }
                }
                if let Some(err) = &toml_error {
                    ui.add_space(4.0);
                    ui.label(RichText::new(format!("{}{err}", i18n::t("解析失败：", "Parse error: "))).size(FONT_SM).color(ERR()));
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if kit::button(ui, kit::Btn::new(i18n::t("应用到表单", "Apply to Form"))).clicked() {
                        toml_edited = true;
                        match apply_toml_draft(&toml_draft, &inst.id, &mut cfg) {
                            Ok(extra) => {
                                toml_extra = extra;
                                toml_error = None;
                                changed = true;
                            }
                            Err(e) => toml_error = Some(e),
                        }
                    }
                    if kit::button(ui, kit::Btn::new(i18n::t("用表单刷新 TOML", "Refresh from Form"))).clicked() {
                        toml_draft = config::encode_with_extras(&cfg, &toml_extra, true);
                        toml_error = None;
                        toml_edited = true;
                    }
                    let extra_count = toml_extra.as_table().iter().count();
                    if extra_count > 0 {
                        ui.label(
                            RichText::new(format!("保留 {extra_count} 组额外参数"))
                                .size(FONT_XS)
                                .color(MUTED()),
                        );
                    }
                });
            });
        }
        }

        ui.add_space(20.0);

        self.config = cfg;
        self.instance_name = instance_name;
        self.rpc_port_text = rpc_text;
        self.auto_start = auto_start;
        self.remote_manage = remote;
        self.whitelist_text = whitelist;
        self.console_level = level;
        self.web_managed = web_managed;
        self.config_server_text = config_server_text;
        self.machine_id_text = machine_id_text;
        self.show_advanced = show_advanced;
        self.secret_visible = secret_visible;
        self.toml_open = toml_open;
        self.toml_extra = toml_extra;
        if toml_edited {
            self.toml_editor = toml_draft;
        } else if changed && !web_managed {
            self.toml_editor = config::encode_with_extras(&self.config, &self.toml_extra, true);
        }
        self.toml_error = toml_error;
        if changed {
            self.config_dirty = true;
        }
        if copy_machine_id {
            let mid = if self.machine_id_text.trim().is_empty() {
                inst.id.clone()
            } else {
                self.machine_id_text.trim().to_owned()
            };
            ctx.copy_text(mid.clone());
            self.toast(&ctx, format!("已复制设备标识：{mid}"), true);
        }
        if copy_vip {
            self.copy_ip(&ctx);
        }
        if copy_remote {
            let vip = self.display_ip();
            if vip.is_empty() || remote_port == 0 {
                self.toast(&ctx, "启动网络后才能得到远端可访问的 RPC 地址", false);
            } else {
                let addr = format!("{vip}:{remote_port}");
                ctx.copy_text(addr.clone());
                self.toast(&ctx, format!("已复制远端 RPC 地址：{addr}"), true);
            }
        }
        if open_picker {
            self.open_public_picker();
        }
        if clipboard_clicked {
            self.import_toml_from_clipboard(&ctx);
        }
        if copy_clicked {
            let mut copy = self.config.clone();
            copy.instance_id = inst.id.clone();
            ctx.copy_text(config::encode_with_extras(&copy, &self.toml_extra, true));
            self.toast(&ctx, "TOML 已复制到剪贴板", true);
        }
        if save_clicked {
            self.save_config(&ctx);
        }
        if reset_clicked {
            self.reset_config(&ctx);
        }
        if clone_clicked {
            self.clone_instance(&ctx);
        }
        if delete_clicked {
            self.confirm_remove();
        }
    }

    fn logs_tab(&mut self, ui: &mut egui::Ui) {
        let w = ui.available_width();
        let p = ui.painter().clone();

        let line_h = Some(FONT_SM * 1.5);
        let mono = |color: Color32, bg: Color32| {
            let mut fmt = egui::TextFormat::simple(FontId::monospace(FONT_SM), color);
            fmt.background = bg;
            fmt.line_height = line_h;
            fmt
        };
        let mut text = String::new();
        let mut job = egui::text::LayoutJob::default();
        let mut shown = 0usize;
        for entry in self.logs.iter().filter(|e| self.log_filter.matches(&e.level)) {
            let lc = match entry.level.as_str() {
                "INFO" => RX(),
                "WARN" => WARN(),
                "ERROR" => ERR(),
                "DEBUG" => DIM(),
                _ => MUTED(),
            };
            let time = if entry.time.is_empty() {
                "        "
            } else {
                entry.time.as_str()
            };
            let level_col = if entry.level.is_empty() {
                "       ".to_owned()
            } else {
                format!(" {:<5} ", entry.level)
            };
            job.append(time, 0.0, mono(DIM(), Color32::TRANSPARENT));
            job.append("  ", 0.0, mono(DIM(), Color32::TRANSPARENT));
            job.append(&level_col, 0.0, mono(lc, lc.gamma_multiply(0.12)));
            job.append(" ", 0.0, mono(DIM(), Color32::TRANSPARENT));
            job.append(&entry.lines[0], 0.0, mono(TEXT(), Color32::TRANSPARENT));
            job.append("\n", 0.0, mono(TEXT(), Color32::TRANSPARENT));
            text.push_str(time);
            text.push_str("  ");
            text.push_str(&level_col);
            text.push(' ');
            text.push_str(&entry.lines[0]);
            text.push('\n');
            for cont in &entry.lines[1..] {
                job.append(LOG_INDENT, 0.0, mono(DIM(), Color32::TRANSPARENT));
                job.append(cont, 0.0, mono(TEXT(), Color32::TRANSPARENT));
                job.append("\n", 0.0, mono(TEXT(), Color32::TRANSPARENT));
                text.push_str(LOG_INDENT);
                text.push_str(cont);
                text.push('\n');
            }
            shown += 1;
        }
        let mut copy_logs = false;

        let card_h = (ui.available_height() - 12.0).max(240.0);
        let (r, _) = ui.allocate_exact_size(Vec2::new(w, card_h), Sense::hover());
        card(&p, r);
        let log_title = i18n::t("运行日志", "Runtime Logs");
        txt_bold(&p, Pos2::new(r.left() + 18.0, r.top() + 16.0), Align2::LEFT_TOP, log_title, FONT_LG, TEXT());
        let running = self.active_running();
        if !running {
            let tag_x = r.left() + 18.0 + text_w(log_title, FONT_LG) + 10.0;
            txt(&p, Pos2::new(tag_x, r.top() + 19.0), Align2::LEFT_TOP, i18n::t("(网络未运行)", "(Stopped)"), FONT_SM, DIM());
        }

        let filters = [LogFilter::All, LogFilter::Info, LogFilter::Warn, LogFilter::Error];
        let mut x = r.right() - 18.0;
        for filter in filters.iter().rev() {
            let label = filter.label();
            let cw = text_w(label, FONT_XS) + 16.0;
            x -= cw;
            let rect = Rect::from_min_size(Pos2::new(x, r.top() + 14.0), Vec2::new(cw, 20.0));
            let resp = ui.interact(rect, egui::Id::new(("log-filter", label)), Sense::click());
            let active = self.log_filter == *filter;
            p.rect_filled(rect, CornerRadius::same(10), if active { filter.color().gamma_multiply(0.16) } else { CARD_HI() });
            txt(&p, rect.center(), Align2::CENTER_CENTER, label, FONT_XS, if active { filter.color() } else { MUTED() });
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if resp.clicked() {
                self.log_filter = *filter;
            }
            x -= 6.0;
        }
        x -= 6.0;
        let copy_lbl = i18n::t("复制", "Copy");
        let copy_w = text_w(copy_lbl, FONT_XS) + 16.0;
        x -= copy_w;
        let copy_rect = Rect::from_min_size(Pos2::new(x, r.top() + 14.0), Vec2::new(copy_w, 20.0));
        let copy_resp = ui
            .interact(copy_rect, egui::Id::new("log-copy"), Sense::click())
            .on_hover_text(i18n::t("复制当前筛选下的全部日志", "Copy filtered logs"));
        p.rect_filled(copy_rect, CornerRadius::same(10), CARD_HI());
        txt(
            &p,
            copy_rect.center(),
            Align2::CENTER_CENTER,
            copy_lbl,
            FONT_XS,
            if copy_resp.hovered() { TEXT() } else { MUTED() },
        );
        if copy_resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if copy_resp.clicked() {
            copy_logs = true;
        }

        p.line_segment([Pos2::new(r.left() + 18.0, r.top() + 46.0), Pos2::new(r.right() - 18.0, r.top() + 46.0)], Stroke::new(1.0, BORDER()));

        let list_rect = Rect::from_min_max(
            Pos2::new(r.left() + 18.0, r.top() + 56.0),
            Pos2::new(r.right() - 10.0, r.bottom() - 12.0),
        );
        let mut view: &str = text.as_str();
        let mut layouter = |ui: &egui::Ui, _buffer: &dyn egui::TextBuffer, wrap_width: f32| {
            let mut laid = job.clone();
            laid.wrap.max_width = wrap_width;
            ui.painter().layout_job(laid)
        };
        let hint = if self.logs.is_empty() {
            i18n::t("暂无日志；启动网络后将显示内核日志", "No logs yet; start network to view core logs")
        } else if shown == 0 {
            i18n::t("当前筛选条件下没有日志", "No logs match the current filter")
        } else {
            ""
        };
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(list_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
            |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("logs-scroll")
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .max_height(list_rect.height())
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut view)
                                .id_salt(("logs-view", self.active.as_deref().unwrap_or("")))
                                .font(egui::TextStyle::Monospace)
                                .frame(egui::Frame::NONE)
                                .margin(egui::Margin::symmetric(2, 2))
                                .desired_width(ui.available_width())
                                .hint_text(hint)
                                .layouter(&mut layouter),
                        );
                    });
            },
        );

        if copy_logs {
            let ctx = ui.ctx().clone();
            // Count records, not physical lines: one timestamped segment with
            // its continuation lines reads as a single log entry.
            let count = shown;
            if count == 0 {
                self.toast(&ctx, i18n::t("没有可复制的日志", "No logs to copy"), false);
            } else {
                ctx.copy_text(text);
                let msg = if i18n::is_en() {
                    format!("Copied {count} log entries")
                } else {
                    format!("已复制 {count} 条日志")
                };
                self.toast(&ctx, msg, true);
            }
        }
    }
}

const FORM_LABEL_W: f32 = 104.0;
const FORM_ROW_H: f32 = 28.0;

fn form_label(ui: &mut egui::Ui, text: &str) {
    ui.add_sized(
        [FORM_LABEL_W, FORM_ROW_H],
        egui::Label::new(RichText::new(text).size(FONT_SM).color(MUTED())).halign(egui::Align::LEFT),
    );
}

fn form_label_tip(ui: &mut egui::Ui, text: &str, tip: &str) {
    let resp = ui
        .add_sized(
            [FORM_LABEL_W, FORM_ROW_H],
            egui::Label::new(RichText::new(text).size(FONT_SM).color(MUTED()))
                .halign(egui::Align::LEFT)
                .sense(Sense::hover()),
        )
        .on_hover_text(tip);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Help);
    }
}

fn section_title(ui: &mut egui::Ui, title: &str) {
    ui.add_space(14.0);
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 18.0), Sense::hover());
    let p = ui.painter().clone();
    let cy = rect.center().y;
    p.circle_filled(Pos2::new(rect.left() + 3.0, cy), 2.5, ACCENT());
    p.text(
        Pos2::new(rect.left() + GAP, cy),
        Align2::LEFT_CENTER,
        title,
        bold_font(FONT_BODY),
        TEXT(),
    );
    let galley = p.layout_no_wrap(title.to_owned(), bold_font(FONT_BODY), TEXT());
    let line_x = rect.left() + GAP + galley.size().x + 10.0;
    if line_x < rect.right() - 4.0 {
        p.line_segment(
            [Pos2::new(line_x, cy), Pos2::new(rect.right(), cy)],
            Stroke::new(1.0, BORDER().gamma_multiply(0.7)),
        );
    }
    ui.add_space(6.0);
}

fn open_browser(ctx: &egui::Context, url: &str) {
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        #[link(name = "shell32")]
        extern "system" {
            fn ShellExecuteW(
                hwnd: *mut c_void,
                operation: *const u16,
                file: *const u16,
                parameters: *const u16,
                directory: *const u16,
                show_cmd: i32,
            ) -> isize;
        }
        let op: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
        let target: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
        let _ = ctx;
        unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1, // SW_SHOWNORMAL
            );
        }
    }
    #[cfg(not(windows))]
    {
        ctx.open_url(egui::OpenUrl::new_tab(url));
    }
}

fn read_clipboard_text() -> Result<String, String> {
    #[cfg(windows)]
    {
        let mut last = String::new();
        for attempt in 0..3 {
            match clipboard_win::get_clipboard_string() {
                Ok(text) => return Ok(text),
                Err(err) => last = format!("{err:?}"),
            }
            if attempt < 2 {
                std::thread::sleep(Duration::from_millis(40));
            }
        }
        Err(last)
    }
    #[cfg(not(windows))]
    {
        Err("当前平台不支持读取剪贴板".to_owned())
    }
}

fn text_row(ui: &mut egui::Ui, label: &str, value: &mut String, hint: &str) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        form_label(ui, label);
        let w = ui.available_width();
        changed = ui
            .add_sized(
                [w, FORM_ROW_H],
                egui::TextEdit::singleline(value).hint_text(hint),
            )
            .changed();
    });
    changed
}

fn bool_toggle_row(ui: &mut egui::Ui, label: &str, value: &mut bool) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        if kit::switch(ui, *value) {
            *value = !*value;
            changed = true;
        }
        ui.label(RichText::new(label).size(FONT_BASE).color(MUTED()));
    });
    changed
}

fn bool_toggle_row_tip(ui: &mut egui::Ui, label: &str, value: &mut bool, tip: &str) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        if kit::switch(ui, *value) {
            *value = !*value;
            changed = true;
        }
        let resp = ui
            .add(
                egui::Label::new(RichText::new(label).size(FONT_BASE).color(MUTED()))
                    .sense(Sense::hover()),
            )
            .on_hover_text(tip);
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Help);
        }
    });
    changed
}

fn opt_toggle_row(ui: &mut egui::Ui, label: &str, value: &mut Option<bool>) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        if kit::switch(ui, *value == Some(true)) {
            *value = Some(*value != Some(true));
            changed = true;
        }
        ui.label(RichText::new(label).size(FONT_BASE).color(MUTED()));
    });
    changed
}

fn opt_toggle_row_tip(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut Option<bool>,
    tip: &str,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        if kit::switch(ui, *value == Some(true)) {
            *value = Some(*value != Some(true));
            changed = true;
        }
        let resp = ui
            .add(
                egui::Label::new(RichText::new(label).size(FONT_BASE).color(MUTED()))
                    .sense(Sense::hover()),
            )
            .on_hover_text(tip);
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Help);
        }
    });
    changed
}

fn string_list(ui: &mut egui::Ui, values: &mut Vec<String>, placeholder: &str) -> bool {
    let mut changed = false;
    let mut remove = None;
    for (i, value) in values.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            let w = (ui.available_width() - 36.0).max(100.0);
            if ui
                .add_sized([w, FORM_ROW_H], egui::TextEdit::singleline(value).hint_text(placeholder))
                .changed()
            {
                changed = true;
            }
            if kit::icon_button(ui, icons::Icon::Minus, i18n::t("移除此项", "Remove item"), true).clicked() {
                remove = Some(i);
            }
        });
    }
    if let Some(i) = remove {
        values.remove(i);
        changed = true;
    }
    if kit::button(
        ui,
        kit::Btn::new(i18n::t("添加", "Add"))
            .icon(icons::Icon::Plus)
            .width(76.0)
            .height(theme::CONTROL_H_SM),
    )
    .clicked()
    {
        values.push(String::new());
        changed = true;
    }
    changed
}

fn port_forwards_editor(ui: &mut egui::Ui, forwards: &mut Vec<config::PortForward>) -> bool {
    let mut changed = false;
    let mut remove = None;
    for (i, fwd) in forwards.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            changed |= ui
                .add_sized(
                    [56.0, FORM_ROW_H],
                    egui::TextEdit::singleline(&mut fwd.proto).hint_text("tcp"),
                )
                .changed();
            changed |= ui
                .add_sized(
                    [120.0, FORM_ROW_H],
                    egui::TextEdit::singleline(&mut fwd.bind_ip).hint_text("0.0.0.0"),
                )
                .changed();
            changed |= ui
                .add_sized(
                    [64.0, FORM_ROW_H],
                    egui::DragValue::new(&mut fwd.bind_port).range(1..=65535),
                )
                .changed();
            ui.label(RichText::new("→").size(FONT_BASE).color(MUTED()));
            changed |= ui
                .add_sized(
                    [120.0, FORM_ROW_H],
                    egui::TextEdit::singleline(&mut fwd.dst_ip).hint_text("10.126.126.1"),
                )
                .changed();
            changed |= ui
                .add_sized(
                    [64.0, FORM_ROW_H],
                    egui::DragValue::new(&mut fwd.dst_port).range(1..=65535),
                )
                .changed();
            changed |= ui
                .add_sized(
                    [(ui.available_width() - 36.0).max(80.0), FORM_ROW_H],
                    egui::TextEdit::singleline(&mut fwd.comment).hint_text(i18n::t("备注（可选）", "Comment (optional)")),
                )
                .changed();
            if kit::icon_button(ui, icons::Icon::Minus, i18n::t("移除此条转发", "Remove forward"), true).clicked() {
                remove = Some(i);
            }
        });
    }
    if let Some(i) = remove {
        forwards.remove(i);
        changed = true;
    }
    if kit::button(
        ui,
        kit::Btn::new(i18n::t("添加转发", "Add Forward"))
            .icon(icons::Icon::Plus)
            .width(104.0)
            .height(theme::CONTROL_H_SM),
    )
    .clicked()
    {
        forwards.push(config::PortForward::default());
        changed = true;
    }
    changed
}

fn acl_csv_field(ui: &mut egui::Ui, label: &str, values: &mut Vec<String>, hint: &str) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.add_sized(
            [74.0, FORM_ROW_H],
            egui::Label::new(RichText::new(label).size(FONT_XS).color(MUTED())).halign(egui::Align::LEFT),
        );
        let mut buf = values.join(",");
        let w = (ui.available_width() - 4.0).max(80.0);
        if ui
            .add_sized([w, FORM_ROW_H], egui::TextEdit::singleline(&mut buf).hint_text(hint))
            .changed()
        {
            if buf.is_empty() {
                values.clear();
            } else {
                *values = buf.replace('，', ",").split(',').map(str::to_owned).collect();
            }
            changed = true;
        }
    });
    changed
}

fn acl_editor(ui: &mut egui::Ui, acl: &mut config::AclConfig) -> bool {
    let mut changed = false;

    ui.horizontal(|ui| {
        ui.label(
            RichText::new(i18n::t("访问控制 (ACL)", "Access Control (ACL)"))
                .size(FONT_LG)
                .strong()
                .color(TEXT()),
        );
        if !acl.chains.is_empty() {
            let rule_count: usize = acl.chains.iter().map(|c| c.rules.len()).sum();
            let badge = if i18n::is_en() {
                format!("{} chains · {} rules", acl.chains.len(), rule_count)
            } else {
                format!("{} 条链 · {} 条规则", acl.chains.len(), rule_count)
            };
            kit::chip(ui, &badge, ACCENT(), ACCENT().gamma_multiply(0.14));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let add_btns = [
                (config::AclChainType::Forward, i18n::t("转发链", "Forward")),
                (config::AclChainType::Outbound, i18n::t("出站链", "Outbound")),
                (config::AclChainType::Inbound, i18n::t("入站链", "Inbound")),
            ];
            for (ctype, lbl) in add_btns {
                if kit::button(
                    ui,
                    kit::Btn::new(lbl)
                        .icon(icons::Icon::Plus)
                        .height(theme::CONTROL_H_SM),
                )
                .clicked()
                {
                    let idx = acl.chains.len() + 1;
                    acl.chains.push(config::AclChain::new_default(ctype, idx));
                    changed = true;
                }
            }
        });
    });

    ui.add_space(2.0);
    ui.label(
        RichText::new(i18n::t(
            "控制进出本机及子网转发的流量权限（优先级从高到低匹配，未命中时执行默认动作；多项用逗号分隔）",
            "Control inbound, outbound, and forwarded subnet traffic (higher priority matches first; comma-separated values).",
        ))
        .size(FONT_XS)
        .color(DIM()),
    );
    ui.add_space(8.0);

    if acl.chains.is_empty() {
        ui.label(
            RichText::new(i18n::t(
                "尚未配置访问控制规则，默认允许全部虚拟网络流量。点击右上角添加入站 / 出站 / 转发规则链。",
                "No ACL chains configured; all virtual network traffic is allowed by default.",
            ))
            .size(FONT_SM)
            .color(DIM()),
        );
    }

    let mut remove_chain: Option<usize> = None;
    for (ci, chain) in acl.chains.iter_mut().enumerate() {
        let (type_label, type_col) = match chain.chain_type {
            config::AclChainType::Inbound => (i18n::t("入站", "Inbound"), RX()),
            config::AclChainType::Outbound => (i18n::t("出站", "Outbound"), TX()),
            config::AclChainType::Forward => (i18n::t("转发", "Forward"), WARN()),
        };

        egui::Frame::new()
            .fill(if is_light() { BG() } else { INPUT() })
            .stroke(Stroke::new(1.0, BORDER()))
            .corner_radius(CornerRadius::same(RADIUS))
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    if kit::switch(ui, chain.enabled) {
                        chain.enabled = !chain.enabled;
                        changed = true;
                    }
                    kit::chip(ui, type_label, type_col, type_col.gamma_multiply(0.14));
                    if ui
                        .add_sized(
                            [132.0, FORM_ROW_H],
                            egui::TextEdit::singleline(&mut chain.name)
                                .hint_text(i18n::t("规则链名称", "Chain name")),
                        )
                        .changed()
                    {
                        changed = true;
                    }
                    ui.add_space(4.0);
                    ui.label(RichText::new(i18n::t("默认", "Default")).size(FONT_XS).color(MUTED()));
                    let def_opts = [
                        i18n::t("允许", "Allow"),
                        i18n::t("拒绝", "Drop"),
                        i18n::t("无", "Noop"),
                    ];
                    let def_sel = match chain.default_action {
                        config::AclAction::Allow => 0,
                        config::AclAction::Drop => 1,
                        config::AclAction::Noop => 2,
                    };
                    if let Some(picked) =
                        kit::segmented(ui, &format!("acl-chain-def-{ci}"), &def_opts, def_sel)
                    {
                        chain.default_action = match picked {
                            0 => config::AclAction::Allow,
                            1 => config::AclAction::Drop,
                            _ => config::AclAction::Noop,
                        };
                        changed = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if kit::icon_button(
                            ui,
                            icons::Icon::Minus,
                            i18n::t("移除此规则链", "Remove chain"),
                            true,
                        )
                        .clicked()
                        {
                            remove_chain = Some(ci);
                        }
                    });
                });

                ui.add_space(6.0);
                let mut remove_rule: Option<usize> = None;
                for (ri, rule) in chain.rules.iter_mut().enumerate() {
                    egui::Frame::new()
                        .fill(CARD())
                        .stroke(Stroke::new(1.0, BORDER().gamma_multiply(0.85)))
                        .corner_radius(CornerRadius::same(RADIUS_SM))
                        .inner_margin(egui::Margin::same(8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                if kit::switch(ui, rule.enabled) {
                                    rule.enabled = !rule.enabled;
                                    changed = true;
                                }
                                if ui
                                    .add_sized(
                                        [110.0, FORM_ROW_H],
                                        egui::TextEdit::singleline(&mut rule.name)
                                            .hint_text(i18n::t("规则名", "Rule name")),
                                    )
                                    .changed()
                                {
                                    changed = true;
                                }
                                let act_opts = [i18n::t("允许", "Allow"), i18n::t("拒绝", "Drop")];
                                let act_sel = if rule.action == config::AclAction::Drop { 1 } else { 0 };
                                if let Some(picked) = kit::segmented(
                                    ui,
                                    &format!("acl-rule-act-{ci}-{ri}"),
                                    &act_opts,
                                    act_sel,
                                ) {
                                    rule.action = if picked == 1 {
                                        config::AclAction::Drop
                                    } else {
                                        config::AclAction::Allow
                                    };
                                    changed = true;
                                }
                                let proto_opts = [
                                    i18n::t("全部", "Any"),
                                    "TCP",
                                    "UDP",
                                    "ICMP",
                                ];
                                let proto_sel = match rule.protocol {
                                    config::AclProtocol::Tcp => 1,
                                    config::AclProtocol::Udp => 2,
                                    config::AclProtocol::Icmp | config::AclProtocol::Icmpv6 => 3,
                                    config::AclProtocol::Any => 0,
                                };
                                if let Some(picked) = kit::segmented(
                                    ui,
                                    &format!("acl-rule-proto-{ci}-{ri}"),
                                    &proto_opts,
                                    proto_sel,
                                ) {
                                    rule.protocol = match picked {
                                        1 => config::AclProtocol::Tcp,
                                        2 => config::AclProtocol::Udp,
                                        3 => config::AclProtocol::Icmp,
                                        _ => config::AclProtocol::Any,
                                    };
                                    changed = true;
                                }
                                ui.label(RichText::new(i18n::t("优先级", "Prio")).size(FONT_XS).color(MUTED()));
                                if ui
                                    .add_sized(
                                        [54.0, FORM_ROW_H],
                                        egui::DragValue::new(&mut rule.priority)
                                            .range(0..=65535)
                                            .speed(1.0),
                                    )
                                    .changed()
                                {
                                    changed = true;
                                }
                                if ui
                                    .checkbox(
                                        &mut rule.stateful,
                                        RichText::new(i18n::t("状态追踪", "Stateful"))
                                            .size(FONT_XS)
                                            .color(MUTED()),
                                    )
                                    .changed()
                                {
                                    changed = true;
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if kit::icon_button(
                                            ui,
                                            icons::Icon::Minus,
                                            i18n::t("移除此规则", "Remove rule"),
                                            true,
                                        )
                                        .clicked()
                                        {
                                            remove_rule = Some(ri);
                                        }
                                    },
                                );
                            });

                            ui.add_space(4.0);
                            ui.columns(2, |cols| {
                                changed |= acl_csv_field(
                                    &mut cols[0],
                                    i18n::t("源 IP/网段", "Source IPs"),
                                    &mut rule.source_ips,
                                    "10.126.126.2/32",
                                );
                                changed |= acl_csv_field(
                                    &mut cols[1],
                                    i18n::t("目标 IP/网段", "Dest IPs"),
                                    &mut rule.destination_ips,
                                    "192.168.1.0/24",
                                );
                                changed |= acl_csv_field(
                                    &mut cols[0],
                                    i18n::t("目标端口", "Dest Ports"),
                                    &mut rule.ports,
                                    "22, 80, 8000-8080",
                                );
                                changed |= acl_csv_field(
                                    &mut cols[1],
                                    i18n::t("源端口", "Src Ports"),
                                    &mut rule.source_ports,
                                    "1024-65535",
                                );
                                changed |= acl_csv_field(
                                    &mut cols[0],
                                    i18n::t("源用户组", "Src Groups"),
                                    &mut rule.source_groups,
                                    "admin",
                                );
                                changed |= acl_csv_field(
                                    &mut cols[1],
                                    i18n::t("目标用户组", "Dst Groups"),
                                    &mut rule.destination_groups,
                                    "servers",
                                );
                            });
                        });
                    ui.add_space(4.0);
                }
                if let Some(ri) = remove_rule {
                    chain.rules.remove(ri);
                    changed = true;
                }

                if kit::button(
                    ui,
                    kit::Btn::new(i18n::t("添加规则", "Add Rule"))
                        .icon(icons::Icon::Plus)
                        .height(theme::CONTROL_H_SM),
                )
                .clicked()
                {
                    let n = chain.rules.len();
                    let mut r = config::AclRule::default();
                    r.name = format!("rule_{}", n + 1);
                    r.priority = 1000u32.saturating_sub((n as u32) * 10).max(10);
                    chain.rules.push(r);
                    changed = true;
                }
            });
        ui.add_space(6.0);
    }
    if let Some(ci) = remove_chain {
        acl.chains.remove(ci);
        changed = true;
    }

    ui.add_space(4.0);
    egui::CollapsingHeader::new(
        RichText::new(i18n::t("用户组配置（可选）", "Group Configuration (Optional)"))
            .size(FONT_SM)
            .color(MUTED()),
    )
    .id_salt("acl-group-config")
    .default_open(!acl.group.is_empty())
    .show(ui, |ui| {
        changed |= acl_csv_field(
            ui,
            i18n::t("所属用户组", "Members"),
            &mut acl.group.members,
            "admin, dev",
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new(i18n::t("组密钥声明", "Group Declarations"))
                .size(FONT_XS)
                .color(MUTED()),
        );
        let mut remove_decl: Option<usize> = None;
        for (di, decl) in acl.group.declares.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                let half = ((ui.available_width() - 44.0) / 2.0).max(90.0);
                changed |= ui
                    .add_sized(
                        [half, FORM_ROW_H],
                        egui::TextEdit::singleline(&mut decl.group_name)
                            .hint_text(i18n::t("组名（如 admin）", "Group name")),
                    )
                    .changed();
                changed |= ui
                    .add_sized(
                        [half, FORM_ROW_H],
                        egui::TextEdit::singleline(&mut decl.group_secret)
                            .password(true)
                            .hint_text(i18n::t("组密钥", "Group secret")),
                    )
                    .changed();
                if kit::icon_button(
                    ui,
                    icons::Icon::Minus,
                    i18n::t("移除此组", "Remove group"),
                    true,
                )
                .clicked()
                {
                    remove_decl = Some(di);
                }
            });
        }
        if let Some(di) = remove_decl {
            acl.group.declares.remove(di);
            changed = true;
        }
        if kit::button(
            ui,
            kit::Btn::new(i18n::t("添加用户组", "Add Group"))
                .icon(icons::Icon::Plus)
                .height(theme::CONTROL_H_SM),
        )
        .clicked()
        {
            acl.group.declares.push(config::AclGroupDeclare::default());
            changed = true;
        }
    });

    changed
}

fn lat_color(ms: u32) -> Color32 {
    if ms == 0 {
        MUTED()
    } else if ms < 60 {
        OK()
    } else if ms < 150 {
        WARN()
    } else {
        ERR()
    }
}

fn route_badge(cost: &str) -> (&'static str, Color32) {
    let value = cost.trim().to_lowercase();
    if value == "local" || value == "0" {
        (i18n::t("本机", "Local"), ACCENT())
    } else if value == "p2p" || value == "1" {
        ("P2P", OK())
    } else if value.starts_with("relay") || value.parse::<u32>().is_ok() {
        (i18n::t("中继", "Relay"), WARN())
    } else if value.is_empty() {
        ("—", MUTED())
    } else {
        (i18n::t("未知", "Unknown"), MUTED())
    }
}

fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_owned()
    } else {
        let cut: String = text.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{cut}…")
    }
}

/// Relay servers share a long `PublicServer_` prefix; hiding it keeps the
/// distinctive part of each name inside narrow columns.
fn short_peer_name(name: &str) -> &str {
    name.strip_prefix("PublicServer_").unwrap_or(name)
}

fn catmull_rom(a: Pos2, b: Pos2, c: Pos2, d: Pos2, t: f32) -> Pos2 {
    let t2 = t * t;
    let t3 = t2 * t;
    let mix = |a: f32, b: f32, c: f32, d: f32| {
        0.5 * (2.0 * b
            + (-a + c) * t
            + (2.0 * a - 5.0 * b + 4.0 * c - d) * t2
            + (-a + 3.0 * b - 3.0 * c + d) * t3)
    };
    Pos2::new(mix(a.x, b.x, c.x, d.x), mix(a.y, b.y, c.y, d.y))
}

/// Catmull-Rom through `pts`. Uniform x spacing keeps x linear, so only y
/// can overshoot and the caller clamps it.
fn smooth_curve(pts: &[Pos2], subdiv: usize) -> Vec<Pos2> {
    if pts.len() < 2 {
        return pts.to_vec();
    }
    let n = pts.len();
    let get = |i: isize| pts[i.clamp(0, n as isize - 1) as usize];
    let mut out = Vec::with_capacity((n - 1) * subdiv + 1);
    for i in 0..n - 1 {
        let ii = i as isize;
        let (a, b, c, d) = (get(ii - 1), get(ii), get(ii + 1), get(ii + 2));
        for s in 0..subdiv {
            out.push(catmull_rom(a, b, c, d, s as f32 / subdiv as f32));
        }
    }
    out.push(pts[n - 1]);
    out
}

fn fill_under(p: &egui::Painter, curve: &[Pos2], bottom: f32, color: Color32) {
    let top = color.gamma_multiply(if is_light() { 0.24 } else { 0.28 });
    let fade = Color32::TRANSPARENT;
    let mut mesh = egui::Mesh::default();
    for seg in curve.windows(2) {
        let (a, b) = (seg[0], seg[1]);
        let i0 = mesh.vertices.len() as u32;
        mesh.colored_vertex(a, top);
        mesh.colored_vertex(b, top);
        mesh.colored_vertex(Pos2::new(b.x, bottom), fade);
        mesh.colored_vertex(Pos2::new(a.x, bottom), fade);
        mesh.add_triangle(i0, i0 + 1, i0 + 2);
        mesh.add_triangle(i0, i0 + 2, i0 + 3);
    }
    p.add(egui::Shape::mesh(mesh));
}

fn nice_speed_max(peak: f32) -> f32 {
    let raw = (peak * 1.15).max(0.01);
    let exp = 10f32.powf(raw.log10().floor());
    let mantissa = raw / exp;
    let step = if mantissa <= 1.0 {
        1.0
    } else if mantissa <= 2.0 {
        2.0
    } else if mantissa <= 5.0 {
        5.0
    } else {
        10.0
    };
    step * exp
}

impl Drop for App {
    fn drop(&mut self) {
        if !self.traffic_store.is_empty() {
            settings::write_traffic(&self.traffic_store);
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.process_events(ctx);
        self.poll_update(ctx);
        self.poll_backup(ctx);
        if let Some(due) = self.auto_backup_due {
            if Instant::now() >= due && !self.backup_busy {
                self.auto_backup_due = None;
                self.start_backup_all(ctx, false, true);
            } else {
                ctx.request_repaint_after(Duration::from_millis(500));
            }
        }
        if self.update_rx.is_none()
            && self.update_phase == UpdatePhase::Idle
            && Instant::now() >= self.next_update_check
        {
            self.start_update_check(ctx, false);
        }

        if self.theme_mode == theme::Mode::System
            && theme::resolved_light(ctx, self.theme_mode) != self.light
        {
            self.apply_theme(ctx);
        }

        #[cfg(windows)]
        {
            if self.quitting {
                self.gate.ack_quit();
            }
            if self.gate.take_quit() && !self.quitting {
                if self.config_dirty {
                    // A quit request (tray menu or update helper) must not
                    // silently discard unsaved edits; the prompt decides.
                    self.confirm_close = true;
                } else {
                    self.quitting = true;
                    self.gate.ack_quit();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            if self.gate.take_show() && !self.quitting {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                ctx.request_repaint();
            }
        }

        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting && self.config_dirty {
            self.confirm_close = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }

        ctx.request_repaint_after(Duration::from_millis(500));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        *ui.style_mut() = if self.light {
            self.style_light.clone()
        } else {
            self.style_dark.clone()
        };

        let screen = ui.max_rect();
        let sw = 208.0;
        {
            let bg = ui.painter();
            bg.rect_filled(screen, CornerRadius::ZERO, BG());
            bg.rect_filled(
                Rect::from_min_size(screen.min, Vec2::new(sw, screen.height())),
                CornerRadius::ZERO,
                SIDEBAR(),
            );
            bg.line_segment(
                [
                    Pos2::new(screen.left() + sw, screen.top()),
                    Pos2::new(screen.left() + sw, screen.bottom()),
                ],
                Stroke::new(1.0, BORDER()),
            );
        }

        egui::Panel::left("sidebar")
            .exact_size(sw)
            .resizable(false)
            .show_separator_line(false)
            .show(ui, |ui| self.sidebar(ui));

        egui::CentralPanel::default().show(ui, |ui| {
            self.topbar(ui);
            let full_w = ui.available_width();
            ui.set_width(full_w);
            ui.add_space(6.0);
            match self.tab {
                // The member table and logs view own their scrolling, so these
                // tabs skip the outer page-level scroll to avoid nested bars.
                Tab::Status => self.status_tab(ui),
                Tab::Peers => self.peers_tab(ui),
                Tab::Logs => self.logs_tab(ui),
                _ => {
                    ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let full_w = ui.available_width();
                            ui.set_width(full_w);
                            match self.tab {
                                Tab::Traffic => self.traffic_tab(ui),
                                Tab::Routes => self.routes_tab(ui),
                                Tab::Config => self.config_tab(ui),
                                Tab::Settings => self.settings_tab(ui),
                                Tab::Status | Tab::Peers | Tab::Logs => {}
                            }
                            ui.add_space(24.0);
                        });
                }
            }
        });

        let ctx = ui.ctx().clone();
        self.dialogs(&ctx);

        if self
            .active_instance()
            .map(|i| matches!(i.observed.as_str(), "starting" | "stopping"))
            .unwrap_or(false)
        {
            ctx.request_repaint_after(Duration::from_millis(80));
        }

        if let Some((message, at, ok)) = self.toast.clone() {
            let now = ui.input(|i| i.time);
            if now - at > 3.2 {
                self.toast = None;
            } else {
                let p = ui.ctx().layer_painter(egui::LayerId::new(
                    egui::Order::Foreground,
                    egui::Id::new("toast"),
                ));
                let text_w = text_w(&message, FONT_BASE) + 42.0;
                let rect = Rect::from_center_size(
                    Pos2::new(screen.center().x, screen.bottom() - 34.0),
                    Vec2::new(text_w.min(screen.width() - 40.0), 36.0),
                );
                let tone = if ok { OK() } else { ERR() };
                p.rect_filled(
                    rect.translate(Vec2::new(0.0, 3.0)),
                    CornerRadius::same(18),
                    Color32::from_black_alpha(if is_light() { 22 } else { 64 }),
                );
                p.rect_filled(rect, CornerRadius::same(18), CARD_HI());
                p.rect_stroke(rect, CornerRadius::same(18), Stroke::new(1.0, tone.gamma_multiply(0.55)), StrokeKind::Inside);
                p.circle_filled(Pos2::new(rect.left() + 16.0, rect.center().y), 3.5, tone);
                txt(&p, Pos2::new(rect.left() + 26.0, rect.center().y), Align2::LEFT_CENTER, truncate(&message, 60), FONT_BASE, if ok { TEXT() } else { ERR() });
            }
        }

        if self.confirm_close {
            let mut keep_open = true;
            let mut cancel = false;
            let mut exit = false;
            let _ = egui::Window::new("退出 EasyTier")
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
                .open(&mut keep_open)
                .show(ui.ctx(), |ui| {
                    ui.label("当前网络配置有未保存的修改，退出后将丢失。");
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if kit::button(ui, kit::Btn::new("取消")).clicked() {
                            cancel = true;
                        }
                        if kit::button(ui, kit::Btn::new("仍要退出")).clicked() {
                            exit = true;
                        }
                    });
                });
            if exit {
                self.confirm_close = false;
                self.quitting = true;
                #[cfg(windows)]
                self.gate.ack_quit();
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            } else if cancel || !keep_open {
                self.confirm_close = false;
            }
        }
    }
}

fn main() -> eframe::Result<()> {
    #[cfg(windows)]
    let result = windows_main();
    #[cfg(not(windows))]
    let result = eframe::run_native(
        "EasyTier Native",
        native_options(),
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    );
    result
}

#[cfg(windows)]
fn windows_main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(idx) = args.iter().position(|arg| arg == "--apply-update") {
        if let Some(target) = args.get(idx + 1) {
            let service_arg = args
                .iter()
                .position(|arg| arg == "--apply-service")
                .and_then(|i| args.get(i + 1))
                .map(std::path::Path::new);
            std::process::exit(updater::run_apply(std::path::Path::new(target), service_arg));
        }
        std::process::exit(2);
    }
    let helper = args
        .iter()
        .any(|arg| matches!(arg.as_str(), "--tray" | "--minimized" | "--silent"));
    if helper {
        gate::enable_dpi_awareness();
        let open_ui = args.iter().any(|arg| arg == "--show");
        tray::run_helper(open_ui);
        return Ok(());
    }
    let Some(gate) = gate::claim_ui() else {
        return Ok(());
    };
    gate::enable_dpi_awareness();
    gate::spawn_tray_helper();
    eframe::run_native(
        "EasyTier Native",
        native_options(),
        Box::new(move |cc| Ok(Box::new(App::new(cc, gate)))),
    )
}

/// Returns `(inner_size, outer_position, min_inner_size)` centered inside the
/// primary Windows work area (excluding the taskbar) so launching or restoring
/// from the system tray never pushes the bottom of the window behind the taskbar.
#[cfg(windows)]
fn initial_window_geometry() -> ([f32; 2], Option<[f32; 2]>, [f32; 2]) {
    #[repr(C)]
    struct WinRect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    #[link(name = "user32")]
    extern "system" {
        fn SystemParametersInfoW(
            ui_action: u32,
            ui_param: u32,
            pv_param: *mut WinRect,
            f_win_ini: u32,
        ) -> i32;
        fn GetDpiForSystem() -> u32;
    }
    const SPI_GETWORKAREA: u32 = 0x0030;

    let mut rect = WinRect {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let ok = unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut rect, 0) } != 0;
    if !ok || rect.right <= rect.left || rect.bottom <= rect.top {
        return ([1120.0, 740.0], None, [960.0, 620.0]);
    }
    let dpi = unsafe { GetDpiForSystem() }.max(96) as f32;
    let scale = dpi / 96.0;
    let work_x = rect.left as f32 / scale;
    let work_y = rect.top as f32 / scale;
    let work_w = (rect.right - rect.left) as f32 / scale;
    let work_h = (rect.bottom - rect.top) as f32 / scale;

    // Reserve space for the Windows title bar (~36px) and subtle margin so the
    // bottom edge stays cleanly above the taskbar even on 1080p @ 150% displays.
    let frame_h = 38.0;
    let inner_w = 1120.0_f32.min((work_w - 32.0).max(860.0));
    let inner_h = 740.0_f32.min((work_h - frame_h - 24.0).max(540.0));
    let min_w = 960.0_f32.min(inner_w);
    let min_h = 620.0_f32.min(inner_h);

    let pos_x = work_x + ((work_w - inner_w) * 0.5).max(0.0);
    let pos_y = work_y + ((work_h - (inner_h + frame_h)) * 0.5).max(6.0);
    ([inner_w, inner_h], Some([pos_x, pos_y]), [min_w, min_h])
}

#[cfg(not(windows))]
fn initial_window_geometry() -> ([f32; 2], Option<[f32; 2]>, [f32; 2]) {
    ([1120.0, 740.0], None, [960.0, 620.0])
}

fn native_options() -> eframe::NativeOptions {
    let (icon_w, icon_h, icon_rgba) = app_icon();
    let (inner, pos, min_inner) = initial_window_geometry();
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size(inner)
        .with_min_inner_size(min_inner)
        .with_title("EasyTier")
        .with_icon(egui::IconData {
            rgba: icon_rgba,
            width: icon_w,
            height: icon_h,
        });
    if let Some(p) = pos {
        viewport = viewport.with_position(p);
    }
    eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    }
}
