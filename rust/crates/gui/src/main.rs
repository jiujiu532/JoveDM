//! JoveDM 原生桌面端（CPUI CPU 渲染）
//!
//! 职责：
//! 1. 启动有界并发桌面代理引擎（proxy, 0.0.0.0:7899）
//! 2. 通过 cpui::Waker 实现后台代理日志零轮询实时唤醒
//! 3. 仿 Winc 圆润清新风格与克制丝滑动效（空闲 0 重绘）
//! 4. 启动时补写 player_settings.json（客户端关闭弹窗修复）
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod theme;

use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use cpui::{App, AppControl, Appearance, Bitmap, CursorIcon, IconName, Motion, Options, Rect, Ui, Window};
use proxy::{LogTag, ProxyEngine, UiEvent, UiLine};

/// 内存中保留的最大实时日志条数
const MAX_UI_LOGS: usize = 800;
/// 按钮复制反馈保持时长
const COPY_FEEDBACK_DURATION: Duration = Duration::from_millis(1400);
/// 命中补丁后的柔和翡翠脉冲高亮时长
const PATCH_PULSE_DURATION: Duration = Duration::from_millis(650);
/// 顶部居中胶囊通知显示时长
const NOTICE_DURATION: Duration = Duration::from_millis(1800);

/// 代理地址视图模式
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum AddrMode {
    #[default]
    Local,
    Lan,
}

/// 复制反馈目标
#[derive(Clone, Copy, PartialEq, Eq)]
enum CopyKind {
    Addr,
    Logs,
}

/// 顶部居中自适应胶囊通知
struct Notice {
    text: String,
    success: bool,
    until: Instant,
}

struct JoveApp {
    /// 共享代理引擎（启动前完成初始化）
    engine: Option<Arc<ProxyEngine>>,
    /// 启动异常信息（如 PEM 缺失或端口绑定失败）
    startup_error: Option<String>,
    /// 日志文件路径（与 exe 同目录）
    log_path: PathBuf,
    /// 本机代理地址
    local_addr: String,
    /// 局域网代理地址（可选）
    lan_addr: Option<String>,
    /// 当前选中地址模式
    addr_mode: AddrMode,
    /// 当前外观模式（跟随系统 / 浅色 / 深色）
    appearance: Appearance,
    /// 是否已完成后台服务与 Waker 绑定
    started: bool,
    /// 代理是否处于监听运行中
    running: bool,
    /// 零轮询事件接收端
    rx: Option<mpsc::Receiver<UiEvent>>,
    /// 实时流量日志
    logs: Vec<UiLine>,
    /// 累计改写次数
    rewrite_count: u64,
    /// 最近一次命中补丁的高亮截止时刻（到期后回到 0 重绘静止态）
    pulse_until: Option<Instant>,
    /// 最近一次复制反馈（目标 + 截止时刻）
    copied: Option<(CopyKind, Instant)>,
    /// 顶部居中轻量化胶囊通知（不遮挡内容，自适应短宽）
    notice: Option<Notice>,
}

impl JoveApp {
    fn init() -> Self {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_default();
        let log_path = exe_dir.join("vip_proxy_log.jsonl");
        let local_addr = format!("127.0.0.1:{}", proxy::PORT_GUI);
        let lan_addr = detect_lan_addr();

        let (engine, startup_error) = match find_pem(&exe_dir)
            .and_then(|p| std::fs::read(&p).map_err(|e| format!("读取私钥失败 ({}): {e}", p.display())))
            .and_then(|pem| ProxyEngine::gui(&pem, log_path.clone()))
        {
            Ok(eng) => (Some(Arc::new(eng)), None),
            Err(err) => (None, Some(err)),
        };

        fix_close_dialog();

        Self {
            engine,
            startup_error,
            log_path,
            local_addr,
            lan_addr,
            addr_mode: AddrMode::Local,
            appearance: Appearance::System,
            started: false,
            running: false,
            rx: None,
            logs: Vec::new(),
            rewrite_count: 0,
            pulse_until: None,
            copied: None,
            notice: None,
        }
    }

    fn current_addr(&self) -> &str {
        match (self.addr_mode, self.lan_addr.as_deref()) {
            (AddrMode::Lan, Some(lan)) => lan,
            _ => &self.local_addr,
        }
    }

    fn start_proxy_once(&mut self, app: &AppControl<'_>) {
        if self.started {
            return;
        }
        self.started = true;

        let Some(engine) = self.engine.clone() else {
            if let Some(err) = &self.startup_error {
                self.logs.push(UiLine {
                    text: format!("初始化失败：{err}"),
                    tag: LogTag::Err,
                });
            }
            return;
        };

        let (tx, rx) = mpsc::channel::<UiEvent>();
        let waker = app.waker();
        engine.set_ui_sink(
            tx,
            Arc::new(move || {
                waker.wake();
            }),
        );
        self.rx = Some(rx);
        self.running = true;

        std::thread::spawn(move || {
            if let Err(err) = proxy::serve(
                Arc::clone(&engine),
                ("0.0.0.0", proxy::PORT_GUI),
                proxy::DEFAULT_WORKERS,
            ) {
                engine.emit_ui_notice(err, LogTag::Err);
            }
        });
    }

    fn drain_events(&mut self) {
        let Some(rx) = &self.rx else { return };
        let mut hit_patch = false;
        while let Ok(ev) = rx.try_recv() {
            self.rewrite_count = ev.rewrite_count;
            if ev.patched {
                hit_patch = true;
            }
            if ev.line.tag == LogTag::Err && ev.line.text.starts_with("监听 ") {
                self.running = false;
            }
            self.logs.push(ev.line);
        }
        if self.logs.len() > MAX_UI_LOGS {
            let extra = self.logs.len() - MAX_UI_LOGS;
            self.logs.drain(0..extra);
        }
        if hit_patch {
            self.pulse_until = Some(Instant::now() + PATCH_PULSE_DURATION);
        }
    }

    fn next_appearance(cur: Appearance) -> Appearance {
        match cur {
            Appearance::System => Appearance::Light,
            Appearance::Light => Appearance::Dark,
            Appearance::Dark => Appearance::System,
        }
    }

    fn appearance_meta(cur: Appearance) -> (IconName, &'static str) {
        match cur {
            Appearance::System => (IconName::Monitor, "外观：跟随系统（点击切换）"),
            Appearance::Light => (IconName::Sun, "外观：清新浅色（点击切换）"),
            Appearance::Dark => (IconName::Moon, "外观：温润深色（点击切换）"),
        }
    }

    fn is_copied(&mut self, kind: CopyKind, now: Instant) -> bool {
        match self.copied {
            Some((k, until)) if now < until => k == kind,
            Some(_) => {
                self.copied = None;
                false
            }
            None => false,
        }
    }

    fn show_notice(&mut self, text: impl Into<String>, success: bool, now: Instant) {
        self.notice = Some(Notice {
            text: text.into(),
            success,
            until: now + NOTICE_DURATION,
        });
    }

    fn open_log_file(&mut self, now: Instant) {
        if self.log_path.is_file() {
            let _ = std::process::Command::new("cmd")
                .args(["/C", "start", "", &self.log_path.to_string_lossy()])
                .spawn();
        } else {
            self.show_notice("尚未生成日志", false, now);
        }
    }
}

impl App for JoveApp {
    fn update(&mut self, app: &mut AppControl<'_>) {
        self.start_proxy_once(app);
        self.drain_events();
        if app.windows().is_empty() {
            app.quit();
        }
    }

    fn close_requested(&mut self, _window: Window) -> bool {
        true
    }

    fn ui(&mut self, ui: &mut Ui<'_>) {
        let now = Instant::now();
        // 计算瞬态反馈到期时间，仅在倒计时期间请求一次定时重绘，空闲时 0 重绘
        let pulse_active = match self.pulse_until {
            Some(until) if now < until => {
                ui.request_repaint_after(until.saturating_duration_since(now));
                true
            }
            Some(_) => {
                self.pulse_until = None;
                false
            }
            None => false,
        };
        if let Some((_, until)) = self.copied {
            if now < until {
                ui.request_repaint_after(until.saturating_duration_since(now));
            } else {
                self.copied = None;
            }
        }
        let notice_active = match &self.notice {
            Some(n) if now < n.until => {
                ui.request_repaint_after(n.until.saturating_duration_since(now));
                true
            }
            _ => false,
        };

        // 命中补丁时驱动状态点光晕与计数柔光
        let pulse_t = ui.animate_with(
            "patch_pulse",
            if pulse_active { 1.0 } else { 0.0 },
            Motion::new(0.32).cubic_bezier(0.2, 0.0, 0.0, 1.0),
        );
        // 顶部居中胶囊通知的丝滑进出动效
        let notice_t = ui.animate_with(
            "top_notice",
            if notice_active { 1.0 } else { 0.0 },
            Motion::new(0.20).cubic_bezier(0.2, 0.0, 0.0, 1.0),
        );
        if !notice_active && notice_t <= 0.005 {
            self.notice = None;
        }

        let t = ui.theme();
        let addr_copied = self.is_copied(CopyKind::Addr, now);
        let logs_copied = self.is_copied(CopyKind::Logs, now);
        let status_color = if self.running { t.accent } else { t.danger };
        let status_label = if self.running { "运行中" } else { "未就绪" };

        ui.stack().fill().children(|ui| {
            // 主界面：大气品牌顶栏 + 两段式一体化功能面板
            ui.column().fill().px(14).pt(14).pb(14).gap(12).children(|ui| {
                // 1. 顶部品牌栏：有分量的主标题与状态指示 + 右侧外观切换
                //    中间天然留白，供顶部居中短胶囊通知零遮挡展示
                ui.row().w_fill().items_center().px(2).gap(10).children(|ui| {
                    ui.column().gap(2).children(|ui| {
                        ui.text("JoveDM")
                            .text_size(19.0)
                            .line_height(21.0)
                            .font_bold()
                            .text_color(t.foreground);

                        ui.row().items_center().gap(5).children(|ui| {
                            ui.canvas(10.0, 10.0).paint(move |p| {
                                let c = (5.0, 5.0);
                                if pulse_t > 0.01 {
                                    let halo = status_color.alpha(0.38 * pulse_t);
                                    p.circle(c, 2.8 + 2.0 * pulse_t, 1.4, halo);
                                }
                                let r = 2.8 + 0.35 * pulse_t;
                                p.rounded(
                                    Rect::new(c.0 - r, c.1 - r, r * 2.0, r * 2.0),
                                    r,
                                    status_color,
                                );
                            });
                            ui.text(status_label)
                                .text_size(11.5)
                                .font_medium()
                                .text_color(if self.running {
                                    t.muted_foreground
                                } else {
                                    t.danger
                                });
                        });
                    });

                    ui.spacer();

                    let (icon, tip) = Self::appearance_meta(self.appearance);
                    if ui
                        .button("切换外观")
                        .ghost()
                        .small()
                        .icon(icon)
                        .icon_only()
                        .tooltip(tip)
                        .clicked()
                    {
                        self.appearance = Self::next_appearance(self.appearance);
                        ui.set_appearance(self.appearance);
                    }
                });

                // 2. 统一「代理状态与接入」主控面板（注意：不可对自适应高度的 column 加 overflow_hidden）
                ui.column()
                    .w_fill()
                    .p(1)
                    .bg(t.border)
                    .rounded_lg()
                    .children(|ui| {
                        // 上半区：核心改写计数 + 本机/局域网模式切换
                        ui.row()
                            .w_fill()
                            .items_center()
                            .px(15)
                            .py(13)
                            .gap(10)
                            .bg(t.surface)
                            .rounded_t(13.0)
                            .children(|ui| {
                                let count_color = t.foreground.mix(t.accent, 0.72 * pulse_t);
                                ui.row().items_end().gap(6).children(|ui| {
                                    ui.text(format_args!("{}", self.rewrite_count))
                                        .text_size(28.0)
                                        .line_height(30.0)
                                        .font_bold()
                                        .tabular_nums(true)
                                        .text_color(count_color);
                                    ui.text("次改写")
                                        .text_size(12.5)
                                        .font_medium()
                                        .muted()
                                        .mb(3);
                                });

                                ui.spacer();

                                if self.lan_addr.is_some() {
                                    ui.segmented(&mut self.addr_mode).small().children(|group| {
                                        group.item(AddrMode::Local, "本机").icon(IconName::Laptop);
                                        group.item(AddrMode::Lan, "局域网").icon(IconName::Wifi);
                                    });
                                } else {
                                    ui.row()
                                        .items_center()
                                        .px(8)
                                        .py(3)
                                        .bg(t.muted)
                                        .rounded_full()
                                        .children(|ui| {
                                            ui.text("本机模式")
                                                .text_size(11.5)
                                                .font_medium()
                                                .muted();
                                        });
                                }
                            });

                        // 细分割线：柔和分区，无嵌套卡片感
                        ui.row().w_fill().h(1).bg(t.border).children(|_| {});

                        // 下半区：一体化可点击代理地址栏（整行悬停轻亮，四周 1px 边框完整不断裂）
                        let display_addr = self.current_addr().to_string();
                        let strip_bg = if addr_copied {
                            t.surface.mix(t.accent, 0.09)
                        } else {
                            t.muted.mix(t.surface, 0.50)
                        };
                        let hover_bg = if addr_copied {
                            t.surface.mix(t.accent, 0.14)
                        } else {
                            t.muted.mix(t.surface, 0.20)
                        };

                        let (_, addr_resp) = ui
                            .row()
                            .w_fill()
                            .items_center()
                            .gap(8)
                            .px(15)
                            .py(10)
                            .bg(strip_bg)
                            .rounded_b(13.0)
                            .hover(move |s| s.bg(hover_bg))
                            .children_with_response(|ui| {
                                ui.row()
                                    .items_center()
                                    .px(6)
                                    .py(2)
                                    .bg(t.surface.mix(t.border, 0.35))
                                    .rounded_sm()
                                    .children(|ui| {
                                        ui.text("HTTP")
                                            .mono()
                                            .text_size(10.5)
                                            .font_semibold()
                                            .muted();
                                    });
                                ui.text(&display_addr)
                                    .mono()
                                    .text_size(13.5)
                                    .font_medium()
                                    .truncate()
                                    .w_fill();
                                let (icon, label) = if addr_copied {
                                    (IconName::Check, "已复制")
                                } else {
                                    (IconName::Copy, "复制")
                                };
                                ui.row().items_center().gap(4).children(|ui| {
                                    ui.icon(icon).size(13.5).text_color(t.accent);
                                    ui.text(label)
                                        .text_size(12.0)
                                        .font_semibold()
                                        .text_color(t.accent);
                                });
                            });

                        if addr_resp.hovered() {
                            ui.set_cursor(CursorIcon::Pointer);
                        }
                        if addr_resp.clicked() {
                            let full = format!("http://{display_addr}");
                            ui.copy_text(&full);
                            self.copied = Some((CopyKind::Addr, now + COPY_FEEDBACK_DURATION));
                            self.show_notice("已复制地址", true, now);
                        }
                    });

                // 3. 统一「实时流量」控制台面板（内置头部工具栏 + 分割线 + 虚拟日志列表）
                ui.column()
                    .w_fill()
                    .h_fill()
                    .p(1)
                    .bg(t.border)
                    .rounded_lg()
                    .children(|ui| {
                        // 内置面板顶栏：标题、条数微标与日志专属操作就近归属
                        ui.row()
                            .w_fill()
                            .items_center()
                            .gap(6)
                            .pl(15)
                            .pr(9)
                            .py(8)
                            .bg(t.surface)
                            .rounded_t(13.0)
                            .children(|ui| {
                                ui.text("实时流量")
                                    .text_size(13.0)
                                    .font_semibold()
                                    .text_color(t.foreground);

                                ui.row()
                                    .items_center()
                                    .px(7)
                                    .py(2)
                                    .bg(t.muted)
                                    .rounded_full()
                                    .children(|ui| {
                                        ui.text(format_args!("{} 条", self.logs.len()))
                                            .text_size(11.0)
                                            .font_medium()
                                            .tabular_nums(true)
                                            .muted();
                                    });

                                ui.spacer();

                                if ui
                                    .button("打开日志")
                                    .ghost()
                                    .small()
                                    .icon(IconName::FileText)
                                    .icon_only()
                                    .tooltip("打开本地日志文件")
                                    .clicked()
                                {
                                    self.open_log_file(now);
                                }

                                let copy_icon = if logs_copied {
                                    IconName::Check
                                } else {
                                    IconName::Copy
                                };
                                if ui
                                    .button("复制日志")
                                    .ghost()
                                    .small()
                                    .icon(copy_icon)
                                    .icon_only()
                                    .tooltip("复制全部日志")
                                    .disabled(self.logs.is_empty())
                                    .clicked()
                                {
                                    let all: String = self
                                        .logs
                                        .iter()
                                        .map(|l| l.text.as_str())
                                        .collect::<Vec<_>>()
                                        .join("\n");
                                    ui.copy_text(&all);
                                    self.copied = Some((CopyKind::Logs, now + COPY_FEEDBACK_DURATION));
                                    self.show_notice(
                                        format!("已复制 {} 条", self.logs.len()),
                                        true,
                                        now,
                                    );
                                }

                                if ui
                                    .button("清空日志")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Trash)
                                    .icon_only()
                                    .tooltip("清空当前列表")
                                    .disabled(self.logs.is_empty())
                                    .clicked()
                                {
                                    self.logs.clear();
                                    self.show_notice("已清空日志", false, now);
                                }
                            });

                        ui.row().w_fill().h(1).bg(t.border).children(|_| {});

                        // 日志阅读区
                        ui.column()
                            .fill()
                            .px(10)
                            .py(8)
                            .bg(t.surface.mix(t.background, 0.35))
                            .rounded_b(13.0)
                            .children(|ui| {
                                if self.logs.is_empty() {
                                    ui.column()
                                        .fill()
                                        .items_center()
                                        .justify_center()
                                        .children(|ui| {
                                            ui.empty("等待代理流量")
                                                .icon(IconName::Terminal)
                                                .description("将客户端代理设为上方地址即可实时监测");
                                        });
                                } else {
                                    let logs = &self.logs;
                                    ui.list(logs.len())
                                        .row_height(22.0)
                                        .stick_to_end()
                                        .fill()
                                        .show(|ui, i| {
                                            let item = &logs[i];
                                            let color = theme::log_color(item.tag, &t);
                                            let el = ui
                                                .text(&item.text)
                                                .mono()
                                                .text_size(11.5)
                                                .text_color(color)
                                                .selectable()
                                                .truncate()
                                                .w_fill();
                                            if item.tag == LogTag::Hot {
                                                el.font_semibold();
                                            }
                                        });
                                }
                            });
                    });
            });

            // 顶部居中自适应短胶囊通知（位于顶栏正中留白，不注册交互、完全点击穿透、零遮挡）
            if notice_t > 0.01
                && let Some(notice) = &self.notice
            {
                let (pill_bg, pill_border, pill_fg, icon_color, icon) = if t.is_dark() {
                    let fg = t.foreground;
                    (
                        t.surface.mix(t.muted, 0.6),
                        if notice.success {
                            t.accent.alpha(0.45)
                        } else {
                            t.border_strong
                        },
                        fg,
                        if notice.success { t.accent } else { t.muted_foreground },
                        if notice.success { IconName::Check } else { IconName::Info },
                    )
                } else {
                    let fg = t.tooltip_foreground;
                    (
                        t.tooltip,
                        t.tooltip,
                        fg,
                        if notice.success {
                            cpui::Color::hex(0x4fd1a5)
                        } else {
                            fg.alpha(0.75)
                        },
                        if notice.success { IconName::Check } else { IconName::Info },
                    )
                };

                ui.row()
                    .self_start()
                    .justify_self_center()
                    .mt(8)
                    .offset(0.0, -5.0 * (1.0 - notice_t))
                    .opacity(notice_t)
                    .items_center()
                    .gap(5)
                    .px(10)
                    .py(4)
                    .max_w(168)
                    .bg(pill_bg)
                    .border(1, pill_border)
                    .rounded_full()
                    .shadow_sm()
                    .children(|ui| {
                        ui.icon(icon).size(12.0).text_color(icon_color);
                        ui.text(&notice.text)
                            .text_size(11.0)
                            .font_medium()
                            .text_color(pill_fg)
                            .truncate();
                    });
            }
        });
    }
}

fn find_pem(exe_dir: &Path) -> Result<PathBuf, String> {
    let candidates = [
        exe_dir.join("embedded_rsa.pem"),
        PathBuf::from("assets/embedded_rsa.pem"),
        PathBuf::from("rust/assets/embedded_rsa.pem"),
        PathBuf::from("../../assets/embedded_rsa.pem"),
        PathBuf::from("../../../assets/embedded_rsa.pem"),
    ];
    for cand in candidates {
        if cand.is_file() {
            return Ok(cand);
        }
    }
    Err("未找到 embedded_rsa.pem（请置于程序同目录或 rust/assets/）".to_string())
}

fn detect_lan_addr() -> Option<String> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("8.8.8.8:80").ok()?;
    s.local_addr()
        .ok()
        .map(|a| format!("{}:{}", a.ip(), proxy::PORT_GUI))
}

/// 补写 player_settings.json（客户端退出确认弹窗修复）
fn fix_close_dialog() {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_default();
    if base.is_empty() {
        return;
    }
    let path = Path::new(&base).join("dmghg-rust/player_settings.json");
    let Ok(data) = std::fs::read_to_string(&path) else {
        return;
    };
    let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&data) else {
        return;
    };
    if v.get("closeActionConfirmed") == Some(&serde_json::Value::Bool(true)) {
        return;
    }
    v["closeAction"] = serde_json::Value::String("exit".into());
    v["closeActionConfirmed"] = serde_json::Value::Bool(true);
    if let Ok(pretty) = serde_json::to_string_pretty(&v) {
        let _ = std::fs::write(&path, pretty);
    }
}

fn main() {
    let app = JoveApp::init();

    let mut options = Options::new("JoveDM")
        .size(360.0, 514.0)
        .min_size(340.0, 380.0)
        .centered()
        .resizable(true)
        .appearance(Appearance::System)
        .themes(theme::fresh_light(), theme::fresh_dark());

    if let Ok(icon) = Bitmap::from_png(include_bytes!("../../../assets/icon.png")) {
        options = options.icon(icon);
    }

    if let Err(err) = cpui::run(options, app) {
        eprintln!("JoveDM 启动失败: {err}");
    }
    // 确保后台代理监听线程随窗口关闭立即退出并释放 7899 端口
    std::process::exit(0);
}
