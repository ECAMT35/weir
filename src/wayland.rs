//! Wayland 运行时：`calloop` 单线程事件循环 + `smithay-client-toolkit` + `river-classic` 协议接入。

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use calloop::EventLoop;
use calloop::signals::{Signal, Signals};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputData, OutputHandler, OutputInfo, OutputState};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::{self, WpFractionalScaleManagerV1},
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use smithay_client_toolkit::reexports::protocols::wp::viewporter::client::{
    wp_viewport::{self, WpViewport},
    wp_viewporter::{self, WpViewporter},
};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::registry_handlers;
use smithay_client_toolkit::seat::pointer::{
    AxisScroll, BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, PointerData, PointerEvent, PointerEventKind,
    PointerHandler,
};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
};
use smithay_client_toolkit::shm::slot::{Buffer, SlotPool};
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{delegate_dispatch2, delegate_registry, dispatch2::Dispatch2};
use tracing::{debug, error, info, warn};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_output, wl_pointer, wl_seat, wl_shm, wl_surface};
use wayland_client::{Connection, Proxy, QueueHandle};

use crate::RunOptions;
use crate::config;
use crate::engine::BarEngine;
use crate::error::WeirError;
use crate::model::{
    BarConfig, BarFrame, BarPosition, CompositorEvent, OutputId, PointerAction, PointerButton,
    ScaleFactor, SeatId, TagMask,
};
use crate::process::ProcessReaper;
use crate::protocol::river_control::zriver_command_callback_v1::{self, ZriverCommandCallbackV1};
use crate::protocol::river_control::zriver_control_v1::{self, ZriverControlV1};
use crate::protocol::river_status::zriver_output_status_v1::{self, ZriverOutputStatusV1};
use crate::protocol::river_status::zriver_seat_status_v1::{self, ZriverSeatStatusV1};
use crate::protocol::river_status::zriver_status_manager_v1::{self, ZriverStatusManagerV1};
use crate::render::BarRenderer;
use crate::status_input::{self, StatusInputController, StatusInputTarget};

/// 解析最终生效的 FIFO 路径（CLI `--fifo` 优先于配置文件中的 `fifo`）。
fn resolve_effective_fifo<'a>(
    cli_fifo: Option<&'a Path>,
    config_fifo: Option<&'a Path>,
) -> Result<Option<&'a Path>, WeirError> {
    if let Some(path) = cli_fifo {
        config::validate_fifo_path(path)?;
        return Ok(Some(path));
    }
    Ok(config_fifo)
}

/// 启动 `Weir` Wayland 状态栏主循环。
pub(crate) fn run_with_options(options: RunOptions) -> Result<(), WeirError> {
    config::validate_output_names("--output", &options.outputs)?;
    let config = config::load_config(options.config.as_deref())?;
    let initial_fifo = resolve_effective_fifo(options.fifo.as_deref(), config.fifo.as_deref())?
        .map(Path::to_path_buf);

    let conn = Connection::connect_to_env()
        .map_err(|err| WeirError::Wayland(format!("连接 Wayland 显示服务器失败: {err}")))?;

    let (globals, event_queue) = registry_queue_init(&conn)
        .map_err(|err| WeirError::Wayland(format!("初始化 Wayland 全局注册表失败: {err}")))?;
    let qh = event_queue.handle();

    let compositor = CompositorState::bind(&globals, &qh)
        .map_err(|err| WeirError::Wayland(format!("缺少 wl_compositor 全局对象: {err}")))?;
    let layer_shell = LayerShell::bind(&globals, &qh)
        .map_err(|err| WeirError::Wayland(format!("缺少 zwlr_layer_shell_v1 全局对象: {err}")))?;
    let shm = Shm::bind(&globals, &qh)
        .map_err(|err| WeirError::Wayland(format!("缺少 wl_shm 全局对象: {err}")))?;
    let river_status_manager: ZriverStatusManagerV1 = globals
        .bind(&qh, 1..=4, RiverStatusManagerData)
        .map_err(|err| {
            WeirError::Wayland(format!(
                "缺少 zriver_status_manager_v1 全局对象（确认正运行在 river-classic 下）: {err}"
            ))
        })?;
    let river_control: Option<ZriverControlV1> = match globals.bind(&qh, 1..=1, RiverControlData) {
        Ok(control) => Some(control),
        Err(err) => {
            warn!(error = %err, "缺少 zriver_control_v1 全局对象，River 直连点击控制不可用");
            None
        }
    };
    let (fractional_scale_manager, viewporter) = bind_fractional_scale_protocols(&globals, &qh);

    let mut event_loop: EventLoop<WeirApp> = EventLoop::try_new()
        .map_err(|err| WeirError::Wayland(format!("创建 calloop 事件循环失败: {err}")))?;

    WaylandSource::new(conn.clone(), event_queue)
        .insert(event_loop.handle())
        .map_err(|err| WeirError::Wayland(format!("挂载 Wayland 事件源失败: {err}")))?;

    let signal_source = Signals::new(&[Signal::SIGHUP, Signal::SIGCHLD])
        .map_err(|err| WeirError::Wayland(format!("注册 SIGHUP/SIGCHLD 信号源失败: {err}")))?;
    event_loop
        .handle()
        .insert_source(signal_source, |event, _, app| match event.signal() {
            Signal::SIGHUP => app.reload_config(),
            Signal::SIGCHLD => {
                app.process_reaper.reap();
            }
            _ => {}
        })
        .map_err(|err| WeirError::Wayland(format!("挂载 SIGHUP/SIGCHLD 事件源失败: {err}")))?;

    let mut renderer = BarRenderer::new();
    renderer.warm_font_index(&config);

    let mut engine = BarEngine::new(config);
    engine.set_output_override(options.outputs);

    let mut app = WeirApp {
        conn,
        qh: qh.clone(),
        registry_state: RegistryState::new(&globals),
        output_state: OutputState::new(&globals, &qh),
        seat_state: SeatState::new(&globals, &qh),
        compositor,
        layer_shell,
        shm,
        river_status_manager,
        river_control,
        fractional_scale_manager,
        viewporter,
        config_path: options.config,
        cli_fifo: options.fifo,
        engine,
        renderer,
        status_input: StatusInputController::new(event_loop.handle()),
        process_reaper: ProcessReaper::new(),
        bars: HashMap::new(),
        seat_statuses: HashMap::new(),
        seat_pointers: HashMap::new(),
    };

    let initial_seats: Vec<_> = app.seat_state.seats().collect();
    for seat in &initial_seats {
        app.bind_seat_status(&qh, seat);
    }

    status_input::attach_status_input(&mut app, initial_fifo.as_deref())?;

    info!("Weir 已初始化 Wayland 连接、StatusLine 输入源与 calloop 事件循环");

    event_loop
        .run(None, &mut app, |app| {
            app.process_reaper.reap();
            app.redraw_if_dirty();
        })
        .map_err(|err| WeirError::Wayland(format!("calloop 事件循环异常退出: {err}")))?;

    Ok(())
}

fn bind_fractional_scale_protocols(
    globals: &wayland_client::globals::GlobalList,
    qh: &QueueHandle<WeirApp>,
) -> (Option<WpFractionalScaleManagerV1>, Option<WpViewporter>) {
    let Ok(manager) =
        globals.bind::<WpFractionalScaleManagerV1, _, _>(qh, 1..=1, FractionalScaleManagerData)
    else {
        debug!("缺少 wp_fractional_scale_manager_v1，降级使用整数 buffer_scale");
        return (None, None);
    };
    let Ok(viewporter) = globals.bind::<WpViewporter, _, _>(qh, 1..=1, ViewporterData) else {
        debug!("缺少 wp_viewporter，降级使用整数 buffer_scale");
        manager.destroy();
        return (None, None);
    };
    (Some(manager), Some(viewporter))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SurfaceCommitScale {
    Viewport {
        logical_width: i32,
        logical_height: i32,
    },
    IntegerBufferScale(i32),
}

/// 单个 **Bar** 表面的缩放状态（支持 `wp_fractional_scale_v1` 与整数 `buffer_scale` 无缝降级）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SurfaceScaleState {
    fractional_enabled: bool,
    integer_scale: i32,
    fractional_scale: Option<ScaleFactor>,
}

impl SurfaceScaleState {
    fn new(initial_integer_scale: i32, fractional_enabled: bool) -> Self {
        Self {
            fractional_enabled,
            integer_scale: initial_integer_scale.max(1),
            fractional_scale: None,
        }
    }

    fn effective_scale(self) -> ScaleFactor {
        if self.fractional_enabled
            && let Some(scale) = self.fractional_scale
        {
            return scale;
        }
        ScaleFactor::from_integer(self.integer_scale)
    }

    fn set_integer_scale(&mut self, new_scale: i32) -> bool {
        let prev = self.effective_scale();
        self.integer_scale = new_scale.max(1);
        self.effective_scale() != prev
    }

    fn set_fractional_120(&mut self, scale_120: u32) -> bool {
        if !self.fractional_enabled {
            return false;
        }
        let prev = self.effective_scale();
        self.fractional_scale = Some(ScaleFactor::from_120ths(scale_120));
        self.effective_scale() != prev
    }

    fn physical_dimensions(self, logical_width: u32, logical_height: u32) -> (u32, u32) {
        let scale = self.effective_scale();
        (
            scale.scale_size(logical_width),
            scale.scale_size(logical_height),
        )
    }

    fn commit_mode(self, logical_width: u32, logical_height: u32) -> Option<SurfaceCommitScale> {
        if self.fractional_enabled {
            let lw = i32::try_from(logical_width).ok().filter(|&v| v > 0)?;
            let lh = i32::try_from(logical_height).ok().filter(|&v| v > 0)?;
            Some(SurfaceCommitScale::Viewport {
                logical_width: lw,
                logical_height: lh,
            })
        } else {
            Some(SurfaceCommitScale::IntegerBufferScale(self.integer_scale))
        }
    }
}

/// 已挂载到单个 **Output** 的 **Bar** 实例状态。
struct ActiveBar {
    output_id: OutputId,
    wl_output: wl_output::WlOutput,
    river_status: ZriverOutputStatusV1,
    layer: LayerSurface,
    fractional_scale: Option<WpFractionalScaleV1>,
    viewport: Option<WpViewport>,
    scale_state: SurfaceScaleState,
    pool: SlotPool,
    active_buffer: Option<Buffer>,
    last_frame: Option<BarFrame>,
    width: u32,
    height: u32,
    configured: bool,
    dirty: bool,
}

impl ActiveBar {
    /// 仅当表面已完成 configure 且处于脏状态时向 `wl_shm` 渲染并提交一帧，成功提交返回 `true`。
    fn present(&mut self, engine: &BarEngine, renderer: &mut BarRenderer) -> bool {
        if !self.configured || !self.dirty || self.width == 0 || self.height == 0 {
            return false;
        }

        let Some(frame) = engine.build_frame(self.output_id, self.width, self.height, renderer)
        else {
            return false;
        };

        if self.commit_frame(&frame, engine.config(), renderer) {
            self.last_frame = Some(frame);
            self.dirty = false;
            return true;
        }
        false
    }

    fn commit_frame(
        &mut self,
        frame: &BarFrame,
        config: &BarConfig,
        renderer: &mut BarRenderer,
    ) -> bool {
        let scale = self.scale_state.effective_scale();
        let (phys_width, phys_height) = self
            .scale_state
            .physical_dimensions(self.width, self.height);
        let Ok(phys_w_i32) = i32::try_from(phys_width) else {
            return false;
        };
        let Ok(phys_h_i32) = i32::try_from(phys_height) else {
            return false;
        };
        let Some(commit_mode) = self.scale_state.commit_mode(self.width, self.height) else {
            return false;
        };
        let stride = phys_w_i32.saturating_mul(4);

        let (buffer, canvas) =
            match self
                .pool
                .create_buffer(phys_w_i32, phys_h_i32, stride, wl_shm::Format::Argb8888)
            {
                Ok(pair) => pair,
                Err(err) => {
                    warn!("分配 wl_shm 双缓冲槽位失败: {err}");
                    return false;
                }
            };

        if let Err(err) = renderer.render_into_argb8888_scaled(frame, config, scale, canvas) {
            warn!("光栅化 Bar 帧失败: {err}");
            return false;
        }

        let surface = self.layer.wl_surface();
        match commit_mode {
            SurfaceCommitScale::Viewport {
                logical_width,
                logical_height,
            } => {
                surface.set_buffer_scale(1);
                if let Some(viewport) = &self.viewport {
                    viewport.set_destination(logical_width, logical_height);
                }
            }
            SurfaceCommitScale::IntegerBufferScale(factor) => {
                surface.set_buffer_scale(factor);
            }
        }

        if let Err(err) = buffer.attach_to(surface) {
            warn!("附加 wl_buffer 到 surface 失败: {err}");
            return false;
        }

        surface.damage_buffer(0, 0, phys_w_i32, phys_h_i32);
        self.layer.commit();
        self.active_buffer = Some(buffer);
        true
    }
}

impl Drop for ActiveBar {
    fn drop(&mut self) {
        if let Some(fs) = self.fractional_scale.take() {
            fs.destroy();
        }
        if let Some(vp) = self.viewport.take() {
            vp.destroy();
        }
        self.river_status.destroy();
    }
}

struct ActiveSeat {
    seat: wl_seat::WlSeat,
    proxy: ZriverSeatStatusV1,
}

impl Drop for ActiveSeat {
    fn drop(&mut self) {
        self.proxy.destroy();
    }
}

/// 单个 **Seat** 的指针句柄与滚轮累计状态。
struct SeatPointerState {
    pointer: wl_pointer::WlPointer,
    scroll_accum: ScrollAccumulator,
}

impl SeatPointerState {
    fn new(pointer: wl_pointer::WlPointer) -> Self {
        Self {
            pointer,
            scroll_accum: ScrollAccumulator::default(),
        }
    }
}

impl Drop for SeatPointerState {
    fn drop(&mut self) {
        if self.pointer.version() >= 3 {
            self.pointer.release();
        }
    }
}

#[derive(Debug, Default)]
struct ScrollAccumulator {
    v120: i32,
    abs: f64,
}

impl ScrollAccumulator {
    fn reset(&mut self) {
        self.v120 = 0;
        self.abs = 0.0;
    }

    fn push_vertical(&mut self, vertical: &AxisScroll) -> Vec<PointerButton> {
        const MAX_STEPS_PER_EVENT: usize = 8;
        const ABS_STEP_PX: f64 = 15.0;
        let mut steps = Vec::new();

        if vertical.discrete != 0 {
            self.reset();
            let button = if vertical.discrete < 0 {
                PointerButton::ScrollUp
            } else {
                PointerButton::ScrollDown
            };
            let count = vertical.discrete.unsigned_abs() as usize;
            for _ in 0..count.min(MAX_STEPS_PER_EVENT) {
                steps.push(button);
            }
        } else if vertical.value120 != 0 {
            self.abs = 0.0;
            self.v120 = self.v120.saturating_add(vertical.value120);
            drain_scroll_detents(&mut self.v120, 120, MAX_STEPS_PER_EVENT, &mut steps);
        } else if vertical.absolute != 0.0 && vertical.absolute.is_finite() {
            self.v120 = 0;
            self.abs += vertical.absolute;
            drain_scroll_detents(&mut self.abs, ABS_STEP_PX, MAX_STEPS_PER_EVENT, &mut steps);
        }

        if vertical.stop {
            self.reset();
        }

        steps
    }
}

fn drain_scroll_detents<T>(accum: &mut T, step: T, max_steps: usize, steps: &mut Vec<PointerButton>)
where
    T: Copy + PartialOrd + std::ops::Neg<Output = T> + std::ops::AddAssign + std::ops::SubAssign,
{
    let neg_step = -step;
    while *accum <= neg_step && steps.len() < max_steps {
        steps.push(PointerButton::ScrollUp);
        *accum += step;
    }
    while *accum >= step && steps.len() < max_steps {
        steps.push(PointerButton::ScrollDown);
        *accum -= step;
    }
}

struct WeirApp {
    conn: Connection,
    qh: QueueHandle<Self>,
    registry_state: RegistryState,
    output_state: OutputState,
    seat_state: SeatState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    river_status_manager: ZriverStatusManagerV1,
    river_control: Option<ZriverControlV1>,
    fractional_scale_manager: Option<WpFractionalScaleManagerV1>,
    viewporter: Option<WpViewporter>,
    config_path: Option<PathBuf>,
    cli_fifo: Option<PathBuf>,
    engine: BarEngine,
    renderer: BarRenderer,
    status_input: StatusInputController<Self>,
    process_reaper: ProcessReaper,
    bars: HashMap<OutputId, ActiveBar>,
    seat_statuses: HashMap<SeatId, ActiveSeat>,
    seat_pointers: HashMap<SeatId, SeatPointerState>,
}

impl Drop for WeirApp {
    fn drop(&mut self) {
        if let Some(control) = self.river_control.take() {
            control.destroy();
        }
        if let Some(mgr) = self.fractional_scale_manager.take() {
            mgr.destroy();
        }
        if let Some(vp) = self.viewporter.take() {
            vp.destroy();
        }
    }
}

impl StatusInputTarget for WeirApp {
    fn status_input_controller(&mut self) -> &mut StatusInputController<Self> {
        &mut self.status_input
    }

    fn on_status_line(&mut self, line: &str) {
        if self.engine.update_status_line(line) {
            self.mark_all_bars_dirty();
        }
    }

    fn on_status_eof(&mut self) {
        if self.engine.handle_status_eof() {
            self.mark_all_bars_dirty();
        }
    }
}

impl WeirApp {
    fn mark_all_bars_dirty(&mut self) {
        for bar in self.bars.values_mut() {
            bar.dirty = true;
        }
    }

    /// 同步单个 `wl_output` 在引擎中的元数据，并按当前过滤规则挂载或卸载 **Bar**。
    fn sync_output_bar(&mut self, qh: &QueueHandle<Self>, output: &wl_output::WlOutput) {
        let Some(info) = self.output_state.info(output) else {
            return;
        };
        let output_id = OutputId(info.id);
        self.engine
            .apply_event(CompositorEvent::OutputAdded { output_id });
        self.engine.apply_event(CompositorEvent::OutputName {
            output_id,
            name: info.name.clone(),
        });

        if self.engine.is_output_allowed(output_id) {
            if let Some(bar) = self.bars.get_mut(&output_id) {
                if bar.scale_state.set_integer_scale(info.scale_factor) {
                    bar.dirty = true;
                }
            } else {
                self.mount_bar_on_output(qh, output, &info);
            }
        } else {
            self.unmount_bar(output_id);
        }
    }

    /// 挂载一个 **Bar** 到指定 `wl_output`。
    fn mount_bar_on_output(
        &mut self,
        qh: &QueueHandle<Self>,
        output: &wl_output::WlOutput,
        info: &OutputInfo,
    ) {
        let output_id = OutputId(info.id);
        let bar_height = self.renderer.bar_height(self.engine.config()).max(1);
        let initial_width = info
            .logical_size
            .and_then(|(w, _)| u32::try_from(w).ok())
            .filter(|&w| w > 0)
            .unwrap_or(1280);

        let fractional_enabled =
            self.fractional_scale_manager.is_some() && self.viewporter.is_some();
        let scale_state = SurfaceScaleState::new(info.scale_factor, fractional_enabled);
        let (init_phys_w, init_phys_h) = scale_state.physical_dimensions(initial_width, bar_height);
        let initial_pool_bytes = (init_phys_w as usize)
            .saturating_mul(init_phys_h as usize)
            .saturating_mul(4)
            .saturating_mul(2)
            .max(4096);
        let pool = match SlotPool::new(initial_pool_bytes, &self.shm) {
            Ok(pool) => pool,
            Err(err) => {
                warn!("创建 wl_shm 缓冲池失败: {err}");
                return;
            }
        };

        let river_status = self.river_status_manager.get_river_output_status(
            output,
            qh,
            RiverOutputStatusData(output_id),
        );

        let surface = self.compositor.create_surface(qh);
        let layer = self.layer_shell.create_layer_surface(
            qh,
            surface,
            Layer::Top,
            Some("weir"),
            Some(output),
        );
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);

        let (fractional_scale, viewport) = match (
            self.fractional_scale_manager.as_ref(),
            self.viewporter.as_ref(),
        ) {
            (Some(mgr), Some(vp)) => (
                Some(mgr.get_fractional_scale(
                    layer.wl_surface(),
                    qh,
                    FractionalScaleData(output_id),
                )),
                Some(vp.get_viewport(layer.wl_surface(), qh, ViewportData)),
            ),
            _ => (None, None),
        };

        apply_layer_geometry(&layer, self.engine.config(), bar_height);

        info!(
            output_id = output_id.0,
            output_name = info.name.as_deref().unwrap_or("<unnamed>"),
            bar_height,
            fractional_scaling = fractional_scale.is_some(),
            initial_scale = scale_state.effective_scale().as_f32(),
            "已在 Output 上挂载 Bar"
        );

        self.bars.insert(
            output_id,
            ActiveBar {
                output_id,
                wl_output: output.clone(),
                river_status,
                layer,
                fractional_scale,
                viewport,
                scale_state,
                pool,
                active_buffer: None,
                last_frame: None,
                width: initial_width,
                height: bar_height,
                configured: false,
                dirty: false,
            },
        );
    }

    fn reload_config(&mut self) {
        if let Err(err) = reload_runtime_config(
            &mut self.engine,
            &mut self.renderer,
            self.config_path.as_deref(),
        ) {
            error!("SIGHUP 重载配置失败，保留旧配置继续运行: {err}");
            return;
        }

        if self.cli_fifo.is_none() {
            let desired_fifo = self.engine.config().fifo.clone();
            if self.status_input.current_fifo_path() != desired_fifo.as_deref()
                && let Err(err) = status_input::attach_status_input(self, desired_fifo.as_deref())
            {
                error!("SIGHUP 重载后切换 StatusLine 输入源失败: {err}");
            }
        }

        let had_bars = !self.bars.is_empty();
        let qh = self.qh.clone();
        let known_outputs: Vec<_> = self.output_state.outputs().collect();
        for output in &known_outputs {
            self.sync_output_bar(&qh, output);
        }

        let new_height = self.renderer.bar_height(self.engine.config()).max(1);
        for bar in self.bars.values_mut() {
            apply_layer_geometry(&bar.layer, self.engine.config(), new_height);
            bar.height = new_height;
            bar.dirty = true;
        }
        if (had_bars || !self.bars.is_empty())
            && let Err(err) = self.conn.flush()
        {
            warn!("SIGHUP 重载后刷新 Wayland 请求队列失败: {err}");
        }
        info!(
            new_height,
            bar_count = self.bars.len(),
            "已通过 SIGHUP 热重载配置并刷新 Bar"
        );
    }

    fn redraw_if_dirty(&mut self) {
        let mut any_committed = false;
        for bar in self.bars.values_mut() {
            if bar.present(&self.engine, &mut self.renderer) {
                any_committed = true;
            }
        }
        if any_committed && let Err(err) = self.conn.flush() {
            warn!("刷新 Wayland 请求队列失败: {err}");
        }
    }

    fn unmount_bar(&mut self, output_id: OutputId) {
        if let Some(_bar) = self.bars.remove(&output_id) {
            debug!(output_id = output_id.0, "已卸载 Bar 并释放表面资源");
        }
    }

    /// 为新发现的 `wl_seat` 绑定 `zriver_seat_status_v1` 并注册初始 **Seat**。
    fn bind_seat_status(&mut self, qh: &QueueHandle<Self>, seat: &wl_seat::WlSeat) {
        let seat_id = SeatId(seat.id().protocol_id());
        if self.seat_statuses.contains_key(&seat_id) {
            return;
        }
        self.engine
            .apply_event(CompositorEvent::SeatAdded { seat_id });
        let proxy =
            self.river_status_manager
                .get_river_seat_status(seat, qh, RiverSeatStatusData(seat_id));
        self.seat_statuses.insert(
            seat_id,
            ActiveSeat {
                seat: seat.clone(),
                proxy,
            },
        );
        debug!(seat_id = seat_id.0, "已绑定 zriver_seat_status_v1");
    }

    /// 在新 `wl_output` 就绪后重建各 **Seat** 的状态订阅，确保合成器补发当前焦点。
    fn refresh_seat_statuses(&mut self, qh: &QueueHandle<Self>) {
        if rebind_seat_statuses(&self.river_status_manager, qh, &mut self.seat_statuses) > 0
            && let Err(err) = self.conn.flush()
        {
            warn!("重建 zriver_seat_status_v1 后刷新 Wayland 请求队列失败: {err}");
        }
    }

    /// 归约 **Seat** 状态事件并按焦点变化标记受影响 **Bar** 重绘。
    fn apply_seat_event(&mut self, event: CompositorEvent) {
        if self.engine.config().mirror_focus {
            self.engine.apply_event(event);
            self.mark_all_bars_dirty();
            return;
        }
        let prev_focused: Vec<OutputId> = self
            .bars
            .keys()
            .copied()
            .filter(|&id| self.engine.is_output_focused(id))
            .collect();
        self.engine.apply_event(event);
        for (&id, bar) in &mut self.bars {
            if prev_focused.contains(&id) || self.engine.is_output_focused(id) {
                bar.dirty = true;
            }
        }
    }

    /// 命中测试指针所在 **Bar** 布局帧并通过 `zriver_control_v1` 或外部命令执行对应动作。
    ///
    /// 若向 `zriver_control_v1` 发送了控制请求，返回 `true` 提示调用方刷新 Wayland 队列。
    fn dispatch_pointer_action(
        &mut self,
        qh: &QueueHandle<Self>,
        output_id: OutputId,
        seat_id: SeatId,
        wl_seat: &wl_seat::WlSeat,
        position: (f64, f64),
        button: PointerButton,
    ) -> bool {
        let Some((lx, ly)) = logical_coords_to_i32(position) else {
            return false;
        };
        let Some(frame) = self
            .bars
            .get(&output_id)
            .and_then(|bar| bar.last_frame.as_ref())
        else {
            return false;
        };

        let Some(action) = self.engine.handle_pointer(frame, seat_id, lx, ly, button) else {
            return false;
        };

        match action {
            PointerAction::River(commands) => {
                let Some(control) = self.river_control.as_ref() else {
                    warn!("收到 River 指针动作但合成器未提供 zriver_control_v1 全局对象");
                    return false;
                };
                for cmd in commands {
                    for arg in cmd.args {
                        control.add_argument(arg);
                    }
                    control.run_command(wl_seat, qh, RiverCommandCallbackData);
                }
                true
            }
            PointerAction::Exec(exec_cmd) => {
                self.process_reaper.spawn(&exec_cmd);
                false
            }
        }
    }
}

fn logical_coords_to_i32(position: (f64, f64)) -> Option<(i32, i32)> {
    let (x, y) = position;
    if !x.is_finite()
        || !y.is_finite()
        || x < 0.0
        || y < 0.0
        || x >= f64::from(i32::MAX)
        || y >= f64::from(i32::MAX)
    {
        return None;
    }
    Some((x.floor() as i32, y.floor() as i32))
}

fn map_wayland_button(button: u32) -> Option<PointerButton> {
    match button {
        BTN_LEFT => Some(PointerButton::Left),
        BTN_MIDDLE => Some(PointerButton::Middle),
        BTN_RIGHT => Some(PointerButton::Right),
        _ => None,
    }
}

/// 重新加载配置并更新 `BarEngine`；若加载或校验失败，保持原配置不变。
pub(crate) fn reload_engine_config(
    engine: &mut BarEngine,
    config_path: Option<&Path>,
) -> Result<(), WeirError> {
    let new_config = config::load_config(config_path)?;
    engine.update_config(new_config);
    Ok(())
}

/// 热重载配置并在字体族变更时同步重建渲染器字体索引。
pub(crate) fn reload_runtime_config(
    engine: &mut BarEngine,
    renderer: &mut BarRenderer,
    config_path: Option<&Path>,
) -> Result<(), WeirError> {
    reload_engine_config(engine, config_path)?;
    renderer.warm_font_index(engine.config());
    Ok(())
}

fn apply_layer_geometry(layer: &LayerSurface, config: &BarConfig, bar_height: u32) {
    let anchor = match config.position {
        BarPosition::Top => Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
        BarPosition::Bottom => Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
    };
    layer.set_anchor(anchor);
    layer.set_size(0, bar_height);
    layer.set_exclusive_zone(i32::try_from(bar_height).unwrap_or(i32::MAX));
    layer.set_margin(
        i32::try_from(config.margin.top).unwrap_or(i32::MAX),
        i32::try_from(config.margin.right).unwrap_or(i32::MAX),
        i32::try_from(config.margin.bottom).unwrap_or(i32::MAX),
        i32::try_from(config.margin.left).unwrap_or(i32::MAX),
    );
    layer.commit();
}

#[derive(Debug, Clone, Copy)]
struct RiverControlData;

impl Dispatch2<ZriverControlV1, WeirApp> for RiverControlData {
    fn event(
        &self,
        _state: &mut WeirApp,
        _proxy: &ZriverControlV1,
        _event: zriver_control_v1::Event,
        _conn: &Connection,
        _qh: &QueueHandle<WeirApp>,
    ) {
    }
}

#[derive(Debug, Clone, Copy)]
struct RiverCommandCallbackData;

impl Dispatch2<ZriverCommandCallbackV1, WeirApp> for RiverCommandCallbackData {
    fn event(
        &self,
        _state: &mut WeirApp,
        _proxy: &ZriverCommandCallbackV1,
        event: zriver_command_callback_v1::Event,
        _conn: &Connection,
        _qh: &QueueHandle<WeirApp>,
    ) {
        match event {
            zriver_command_callback_v1::Event::Success { output } => {
                if !output.is_empty() {
                    debug!(output = %output, "river-control-unstable-v1 指令执行成功");
                }
            }
            zriver_command_callback_v1::Event::Failure { failure_message } => {
                warn!(message = %failure_message, "river-control-unstable-v1 指令执行失败");
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct RiverStatusManagerData;

impl Dispatch2<ZriverStatusManagerV1, WeirApp> for RiverStatusManagerData {
    fn event(
        &self,
        _state: &mut WeirApp,
        _proxy: &ZriverStatusManagerV1,
        _event: zriver_status_manager_v1::Event,
        _conn: &Connection,
        _qh: &QueueHandle<WeirApp>,
    ) {
    }
}

#[derive(Debug, Clone, Copy)]
struct RiverOutputStatusData(OutputId);

impl Dispatch2<ZriverOutputStatusV1, WeirApp> for RiverOutputStatusData {
    fn event(
        &self,
        state: &mut WeirApp,
        _proxy: &ZriverOutputStatusV1,
        event: zriver_output_status_v1::Event,
        _conn: &Connection,
        _qh: &QueueHandle<WeirApp>,
    ) {
        let output_id = self.0;
        let domain_event = match event {
            zriver_output_status_v1::Event::FocusedTags { tags } => {
                CompositorEvent::OutputFocusedTags {
                    output_id,
                    tags: TagMask(tags),
                }
            }
            zriver_output_status_v1::Event::ViewTags { tags } => {
                let view_tags = tags
                    .chunks_exact(4)
                    .map(|chunk| {
                        TagMask(u32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
                    })
                    .collect();
                CompositorEvent::OutputViewTags {
                    output_id,
                    view_tags,
                }
            }
            zriver_output_status_v1::Event::UrgentTags { tags } => {
                CompositorEvent::OutputUrgentTags {
                    output_id,
                    tags: TagMask(tags),
                }
            }
            zriver_output_status_v1::Event::LayoutName { name } => {
                CompositorEvent::OutputLayoutName {
                    output_id,
                    name: Some(name),
                }
            }
            zriver_output_status_v1::Event::LayoutNameClear => CompositorEvent::OutputLayoutName {
                output_id,
                name: None,
            },
        };

        state.engine.apply_event(domain_event);
        if let Some(bar) = state.bars.get_mut(&output_id) {
            bar.dirty = true;
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct RiverSeatStatusData(SeatId);

impl Dispatch2<ZriverSeatStatusV1, WeirApp> for RiverSeatStatusData {
    fn event(
        &self,
        state: &mut WeirApp,
        proxy: &ZriverSeatStatusV1,
        event: zriver_seat_status_v1::Event,
        _conn: &Connection,
        _qh: &QueueHandle<WeirApp>,
    ) {
        let seat_id = self.0;
        if !is_active_seat_proxy(&state.seat_statuses, seat_id, proxy) {
            return;
        }
        let domain_event = match event {
            zriver_seat_status_v1::Event::FocusedOutput { output } => {
                let Some(output_id) = resolve_output_id(state, &output) else {
                    return;
                };
                CompositorEvent::SeatFocusedOutput { seat_id, output_id }
            }
            zriver_seat_status_v1::Event::UnfocusedOutput { output } => {
                let Some(output_id) = resolve_output_id(state, &output) else {
                    return;
                };
                CompositorEvent::SeatUnfocusedOutput { seat_id, output_id }
            }
            zriver_seat_status_v1::Event::FocusedView { title } => {
                CompositorEvent::SeatFocusedView { seat_id, title }
            }
            zriver_seat_status_v1::Event::Mode { name } => {
                CompositorEvent::SeatMode { seat_id, name }
            }
        };

        state.apply_seat_event(domain_event);
    }
}

fn is_active_seat_proxy(
    seat_statuses: &HashMap<SeatId, ActiveSeat>,
    seat_id: SeatId,
    proxy: &ZriverSeatStatusV1,
) -> bool {
    seat_statuses
        .get(&seat_id)
        .is_some_and(|active| &active.proxy == proxy)
}

/// 为所有已绑定的 **Seat** 重建 `zriver_seat_status_v1` 代理并销毁旧代理。
///
/// 根据 `river-status-unstable-v1` 协议，合成器仅对创建订阅时客户端已绑定的
/// `wl_output` 推送 `focused_output`；当热插拔或 `kanshi` 等工具启用新输出时，
/// 通过重建订阅促使合成器重新下发当前焦点。
fn rebind_seat_statuses(
    river_status_manager: &ZriverStatusManagerV1,
    qh: &QueueHandle<WeirApp>,
    seat_statuses: &mut HashMap<SeatId, ActiveSeat>,
) -> usize {
    let count = seat_statuses.len();
    for (&seat_id, active_seat) in seat_statuses.iter_mut() {
        let replacement = river_status_manager.get_river_seat_status(
            &active_seat.seat,
            qh,
            RiverSeatStatusData(seat_id),
        );
        let previous = std::mem::replace(&mut active_seat.proxy, replacement);
        previous.destroy();
        debug!(
            seat_id = seat_id.0,
            "新 Output 就绪，已重建 zriver_seat_status_v1 以同步焦点"
        );
    }
    count
}

fn resolve_output_id(state: &WeirApp, output: &wl_output::WlOutput) -> Option<OutputId> {
    output
        .data::<OutputData>()
        .map(|data| data.with_output_info(|info| OutputId(info.id)))
        .or_else(|| {
            state
                .bars
                .iter()
                .find(|(_, bar)| &bar.wl_output == output)
                .map(|(&id, _)| id)
        })
}

#[derive(Debug, Clone, Copy)]
struct FractionalScaleManagerData;

impl Dispatch2<WpFractionalScaleManagerV1, WeirApp> for FractionalScaleManagerData {
    fn event(
        &self,
        _state: &mut WeirApp,
        _proxy: &WpFractionalScaleManagerV1,
        _event: wp_fractional_scale_manager_v1::Event,
        _conn: &Connection,
        _qh: &QueueHandle<WeirApp>,
    ) {
    }
}

#[derive(Debug, Clone, Copy)]
struct FractionalScaleData(OutputId);

impl Dispatch2<WpFractionalScaleV1, WeirApp> for FractionalScaleData {
    fn event(
        &self,
        state: &mut WeirApp,
        _proxy: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _conn: &Connection,
        _qh: &QueueHandle<WeirApp>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
            && let Some(bar) = state.bars.get_mut(&self.0)
            && bar.scale_state.set_fractional_120(scale)
        {
            bar.dirty = true;
            debug!(
                output_id = self.0.0,
                scale_120 = scale,
                effective_scale = bar.scale_state.effective_scale().as_f32(),
                "收到 wp_fractional_scale_v1 缩放更新，标记 Bar 重绘"
            );
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct ViewporterData;

impl Dispatch2<WpViewporter, WeirApp> for ViewporterData {
    fn event(
        &self,
        _state: &mut WeirApp,
        _proxy: &WpViewporter,
        _event: wp_viewporter::Event,
        _conn: &Connection,
        _qh: &QueueHandle<WeirApp>,
    ) {
    }
}

#[derive(Debug, Clone, Copy)]
struct ViewportData;

impl Dispatch2<WpViewport, WeirApp> for ViewportData {
    fn event(
        &self,
        _state: &mut WeirApp,
        _proxy: &WpViewport,
        _event: wp_viewport::Event,
        _conn: &Connection,
        _qh: &QueueHandle<WeirApp>,
    ) {
    }
}

impl CompositorHandler for WeirApp {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        new_factor: i32,
    ) {
        if let Some(bar) = self
            .bars
            .values_mut()
            .find(|bar| bar.layer.wl_surface() == surface)
            && bar.scale_state.set_integer_scale(new_factor)
        {
            bar.dirty = true;
            debug!(
                output_id = bar.output_id.0,
                new_factor,
                effective_scale = bar.scale_state.effective_scale().as_f32(),
                "Output 整数缩放因子变更，标记 Bar 重绘"
            );
        }
    }

    fn transform_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_transform: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _time: u32,
    ) {
    }

    fn surface_enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for WeirApp {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        self.sync_output_bar(qh, &output);
        self.refresh_seat_statuses(qh);
    }

    fn update_output(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        self.sync_output_bar(qh, &output);
    }

    fn output_destroyed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        let Some(output_id) = resolve_output_id(self, &output) else {
            return;
        };
        let was_focused = self.engine.is_output_focused(output_id);
        self.unmount_bar(output_id);
        self.engine
            .apply_event(CompositorEvent::OutputRemoved { output_id });
        if was_focused && self.engine.config().mirror_focus {
            self.mark_all_bars_dirty();
        }
        let _ = self.conn.flush();
    }
}

impl LayerShellHandler for WeirApp {
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, layer: &LayerSurface) {
        let target_id = self
            .bars
            .iter()
            .find(|(_, bar)| bar.layer.wl_surface() == layer.wl_surface())
            .map(|(&id, _)| id);
        if let Some(output_id) = target_id {
            self.unmount_bar(output_id);
            let _ = self.conn.flush();
        }
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _serial: u32,
    ) {
        let Some(bar) = self
            .bars
            .values_mut()
            .find(|bar| bar.layer.wl_surface() == layer.wl_surface())
        else {
            return;
        };

        if let Some(w) = NonZeroU32::new(configure.new_size.0) {
            bar.width = w.get();
        }
        if let Some(h) = NonZeroU32::new(configure.new_size.1) {
            bar.height = h.get();
        }
        bar.configured = true;
        bar.dirty = true;
        debug!(
            output_id = bar.output_id.0,
            width = bar.width,
            height = bar.height,
            "LayerSurface 配置完成"
        );
    }
}

impl SeatHandler for WeirApp {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _conn: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        self.bind_seat_status(qh, &seat);
    }

    fn new_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer {
            let seat_id = SeatId(seat.id().protocol_id());
            if !self.seat_pointers.contains_key(&seat_id) {
                match self.seat_state.get_pointer(qh, &seat) {
                    Ok(pointer) => {
                        self.seat_pointers
                            .insert(seat_id, SeatPointerState::new(pointer));
                        debug!(seat_id = seat_id.0, "已为 Seat 绑定 wl_pointer");
                    }
                    Err(err) => {
                        warn!(seat_id = seat_id.0, error = %err, "绑定 wl_pointer 失败");
                    }
                }
            }
        }
    }

    fn remove_capability(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer {
            let seat_id = SeatId(seat.id().protocol_id());
            if self.seat_pointers.remove(&seat_id).is_some() {
                debug!(seat_id = seat_id.0, "已释放 Seat 的 wl_pointer");
            }
        }
    }

    fn remove_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        let seat_id = SeatId(seat.id().protocol_id());
        self.seat_pointers.remove(&seat_id);
        self.seat_statuses.remove(&seat_id);
        self.apply_seat_event(CompositorEvent::SeatRemoved { seat_id });
        debug!(seat_id = seat_id.0, "已移除 Seat 及状态监听");
    }
}

impl PointerHandler for WeirApp {
    fn pointer_frame(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        pointer: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        let Some(wl_seat) = pointer.data::<PointerData<()>>().map(PointerData::seat) else {
            return;
        };
        let seat_id = SeatId(wl_seat.id().protocol_id());
        let mut needs_flush = false;

        for event in events {
            let Some(output_id) = self
                .bars
                .iter()
                .find(|(_, bar)| bar.layer.wl_surface() == &event.surface)
                .map(|(&id, _)| id)
            else {
                continue;
            };

            match &event.kind {
                PointerEventKind::Press { button, .. } => {
                    let Some(ptr_button) = map_wayland_button(*button) else {
                        continue;
                    };
                    if self.dispatch_pointer_action(
                        qh,
                        output_id,
                        seat_id,
                        wl_seat,
                        event.position,
                        ptr_button,
                    ) {
                        needs_flush = true;
                    }
                }
                PointerEventKind::Axis { vertical, .. } => {
                    let steps = self
                        .seat_pointers
                        .get_mut(&seat_id)
                        .map(|state| state.scroll_accum.push_vertical(vertical))
                        .unwrap_or_default();
                    for step in steps {
                        if self.dispatch_pointer_action(
                            qh,
                            output_id,
                            seat_id,
                            wl_seat,
                            event.position,
                            step,
                        ) {
                            needs_flush = true;
                        }
                    }
                }
                PointerEventKind::Leave { .. } => {
                    if let Some(state) = self.seat_pointers.get_mut(&seat_id) {
                        state.scroll_accum.reset();
                    }
                }
                PointerEventKind::Enter { .. }
                | PointerEventKind::Motion { .. }
                | PointerEventKind::Release { .. } => {}
            }
        }

        if needs_flush && let Err(err) = self.conn.flush() {
            warn!("刷新 zriver_control_v1 请求队列失败: {err}");
        }
    }
}

impl ShmHandler for WeirApp {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for WeirApp {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }

    registry_handlers![OutputState, SeatState];
}

delegate_registry!(WeirApp);
delegate_dispatch2!(WeirApp);

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    use cosmic_text::fontdb;

    use super::*;
    use crate::model::BarPosition;
    use crate::render::FontProbeConfig;

    struct TestTempDir(PathBuf);

    impl TestTempDir {
        fn new(prefix: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "weir-wayland-test-{prefix}-{}-{seq}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }

        fn write_executable(&self, name: &str, script: &str) -> PathBuf {
            let path = self.0.join(name);
            fs::write(&path, script).expect("write probe script");
            let mut perms = fs::metadata(&path).expect("probe metadata").permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&path, perms).expect("chmod probe");
            path
        }
    }

    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn reload_runtime_config_rebuilds_font_index_on_family_change_even_with_explicit_height() {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        let mut font_paths: Vec<(String, PathBuf)> = Vec::new();
        for face in db.faces() {
            if let fontdb::Source::File(path) = &face.source
                && let Some((family, _)) = face.families.first()
                && !font_paths.iter().any(|(_, p)| p == path)
            {
                font_paths.push((family.clone(), path.clone()));
                if font_paths.len() == 2 {
                    break;
                }
            }
        }
        assert_eq!(font_paths.len(), 2, "expected at least 2 system font files");
        let ((family_a, path_a), (family_b, path_b)) = (&font_paths[0], &font_paths[1]);

        let dir = TestTempDir::new("reload-font");
        let config_path = dir.0.join("config.toml");
        let count_file = dir.0.join("probe-calls.log");
        let payload_a = dir.0.join("a.txt");
        let payload_b = dir.0.join("b.txt");
        fs::write(
            &payload_a,
            format!("{family_a}\t{}\t20-7e\n", path_a.display()),
        )
        .expect("write payload a");
        fs::write(
            &payload_b,
            format!("{family_b}\t{}\t20-7e\n", path_b.display()),
        )
        .expect("write payload b");

        let probe = dir.write_executable(
            "fc-match-reload.sh",
            &format!(
                "#!/bin/sh\n\
                 printf '%s\\n' \"$4\" >> '{}'\n\
                 if [ \"$4\" = \"FontA\" ]; then\n\
                     cat '{}'\n\
                 else\n\
                     cat '{}'\n\
                 fi\n",
                count_file.display(),
                payload_a.display(),
                payload_b.display(),
            ),
        );

        fs::write(&config_path, "height = 32\nfont_family = \"FontA\"\n").expect("write initial");
        let initial = config::load_config(Some(&config_path)).expect("load initial");
        let mut renderer = BarRenderer::with_probe_config(FontProbeConfig {
            command: probe,
            timeout: Duration::from_secs(2),
            allow_system_fallback: false,
        });
        renderer.warm_font_index(&initial);
        let mut engine = BarEngine::new(initial);
        assert_eq!(renderer.loaded_font_file_count(), 1);

        // 1. 仅变更位置、font_family 未变且显式指定 height：幂等跳过，不触发探针
        fs::write(
            &config_path,
            "position = \"bottom\"\nheight = 32\nfont_family = \"FontA\"\n",
        )
        .expect("write same-family update");
        reload_runtime_config(&mut engine, &mut renderer, Some(&config_path))
            .expect("same-family reload should succeed");
        assert_eq!(renderer.bar_height(engine.config()), 32);
        assert_eq!(renderer.loaded_font_file_count(), 1);
        assert_eq!(
            fs::read_to_string(&count_file)
                .expect("read log")
                .lines()
                .collect::<Vec<_>>(),
            vec!["FontA"]
        );

        // 2. 切换 font_family 且仍显式指定 height：即使 bar_height 不排版文本，重载时也应同步重建索引
        fs::write(
            &config_path,
            "position = \"bottom\"\nheight = 32\nfont_family = \"FontB\"\n",
        )
        .expect("write switched-family update");
        reload_runtime_config(&mut engine, &mut renderer, Some(&config_path))
            .expect("switched-family reload should succeed");
        assert_eq!(renderer.bar_height(engine.config()), 32);
        assert_eq!(renderer.loaded_font_file_count(), 2);
        assert_eq!(
            fs::read_to_string(&count_file)
                .expect("read log")
                .lines()
                .collect::<Vec<_>>(),
            vec!["FontA", "FontB"]
        );

        // 3. 非法配置应保留旧配置且不触发索引重建
        fs::write(&config_path, "height = 0\nfont_family = \"FontC\"\n").expect("write invalid");
        assert!(reload_runtime_config(&mut engine, &mut renderer, Some(&config_path)).is_err());
        assert_eq!(engine.config().font_family.as_deref(), Some("FontB"));
        assert_eq!(
            fs::read_to_string(&count_file)
                .expect("read log")
                .lines()
                .collect::<Vec<_>>(),
            vec!["FontA", "FontB"]
        );
    }

    #[test]
    fn reload_engine_config_updates_valid_and_preserves_old_on_invalid() {
        let dir = TestTempDir::new("reload");
        let path = dir.0.join("config.toml");

        fs::write(&path, "position = \"bottom\"\nheight = 32\n").expect("write valid");
        let initial = config::load_config(Some(&path)).expect("load initial");
        let mut engine = BarEngine::new(initial.clone());
        assert_eq!(engine.config().position, BarPosition::Bottom);
        assert_eq!(engine.config().height, Some(32));

        // 写入合法新配置并触发重载
        fs::write(&path, "position = \"top\"\nheight = 40\n").expect("write updated");
        reload_engine_config(&mut engine, Some(&path)).expect("valid reload should succeed");
        assert_eq!(engine.config().position, BarPosition::Top);
        assert_eq!(engine.config().height, Some(40));

        // 写入非法新配置并触发重载：应返回 Err 且保留上一次合法配置
        let before_invalid = engine.config().clone();
        fs::write(&path, "height = 0\n").expect("write invalid");
        assert!(reload_engine_config(&mut engine, Some(&path)).is_err());
        assert_eq!(engine.config(), &before_invalid);
    }

    #[test]
    fn maps_wayland_buttons_coords_and_accumulates_scroll_detents() {
        assert_eq!(map_wayland_button(BTN_LEFT), Some(PointerButton::Left));
        assert_eq!(map_wayland_button(BTN_MIDDLE), Some(PointerButton::Middle));
        assert_eq!(map_wayland_button(BTN_RIGHT), Some(PointerButton::Right));
        assert_eq!(map_wayland_button(0x113), None);

        assert_eq!(logical_coords_to_i32((12.9, 5.1)), Some((12, 5)));
        assert_eq!(logical_coords_to_i32((-0.1, 5.0)), None);
        assert_eq!(logical_coords_to_i32((f64::NAN, 5.0)), None);

        let mut accum = ScrollAccumulator::default();
        // 高精度滚轮累计 60 + 60 = 120 触发一次 ScrollUp
        assert!(
            accum
                .push_vertical(&AxisScroll {
                    value120: -60,
                    ..Default::default()
                })
                .is_empty()
        );
        assert_eq!(
            accum.push_vertical(&AxisScroll {
                value120: -60,
                ..Default::default()
            }),
            vec![PointerButton::ScrollUp]
        );

        // 离散滚轮直接触发对应次数
        assert_eq!(
            accum.push_vertical(&AxisScroll {
                discrete: 2,
                value120: 240,
                ..Default::default()
            }),
            vec![PointerButton::ScrollDown, PointerButton::ScrollDown]
        );
    }

    #[test]
    fn surface_scale_state_supports_fractional_viewport_and_integer_fallback_per_output() {
        // 1. 合成器支持分数缩放：优先采用 preferred_scale，使用 Viewport 并保持 buffer_scale = 1
        let mut main_bar = SurfaceScaleState::new(2, true);
        assert_eq!(main_bar.effective_scale(), ScaleFactor::from_integer(2));
        assert_eq!(
            main_bar.commit_mode(640, 26),
            Some(SurfaceCommitScale::Viewport {
                logical_width: 640,
                logical_height: 26,
            })
        );

        assert!(main_bar.set_fractional_120(180)); // 1.5x
        assert!(!main_bar.set_fractional_120(180)); // 重复推送不触发脏标记
        assert_eq!(main_bar.effective_scale(), ScaleFactor::from_120ths(180));
        assert_eq!(main_bar.physical_dimensions(640, 26), (960, 39));

        // 整数 scale_factor_changed 在分数缩放生效时不覆写 1.5x
        assert!(!main_bar.set_integer_scale(2));
        assert_eq!(main_bar.effective_scale(), ScaleFactor::from_120ths(180));

        // 运行期变更为 1.25x
        assert!(main_bar.set_fractional_120(150));
        assert_eq!(main_bar.physical_dimensions(640, 26), (800, 33));

        // 2. 异构副 Output 无分数缩放（或合成器不支持时无缝降级至整数 buffer_scale）
        let mut sub_bar = SurfaceScaleState::new(1, false);
        assert_eq!(sub_bar.effective_scale(), ScaleFactor::ONE);
        assert_eq!(sub_bar.physical_dimensions(800, 26), (800, 26));
        assert_eq!(
            sub_bar.commit_mode(800, 26),
            Some(SurfaceCommitScale::IntegerBufferScale(1))
        );
        assert!(!sub_bar.set_fractional_120(180));
        assert!(sub_bar.set_integer_scale(2));
        assert_eq!(sub_bar.physical_dimensions(800, 26), (1600, 52));
        assert_eq!(
            sub_bar.commit_mode(800, 26),
            Some(SurfaceCommitScale::IntegerBufferScale(2))
        );

        // 主 Output 保持 1.25x，不受副 Output 变更影响
        assert_eq!(main_bar.physical_dimensions(640, 26), (800, 33));
    }

    fn push_wl_packet(buf: &mut Vec<u8>, obj_id: u32, opcode: u16, payload: &[u8]) {
        let size = u32::try_from(8 + payload.len()).expect("packet size fits u16");
        buf.extend_from_slice(&obj_id.to_le_bytes());
        buf.extend_from_slice(&((size << 16) | u32::from(opcode)).to_le_bytes());
        buf.extend_from_slice(payload);
    }

    fn push_wl_string(buf: &mut Vec<u8>, text: &str) {
        let raw_len = u32::try_from(text.len() + 1).expect("string len fits u32");
        buf.extend_from_slice(&raw_len.to_le_bytes());
        buf.extend_from_slice(text.as_bytes());
        buf.push(0);
        while !buf.len().is_multiple_of(4) {
            buf.push(0);
        }
    }

    #[test]
    fn rebind_seat_statuses_replaces_proxy_destroys_old_and_filters_stale_events() {
        use std::io::{Read, Write};
        use std::os::unix::net::UnixStream;

        let (client_sock, mut server_sock) = UnixStream::pair().expect("create unix stream pair");
        server_sock
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("set server read timeout");

        let server_thread = std::thread::spawn(move || {
            // 读取 wl_display.get_registry(2) + wl_display.sync(3)（共 24 字节）
            let mut init_req = [0u8; 24];
            server_sock
                .read_exact(&mut init_req)
                .expect("read initial handshake");

            let mut reply = Vec::new();
            let mut global_seat = Vec::new();
            global_seat.extend_from_slice(&1u32.to_le_bytes());
            push_wl_string(&mut global_seat, "wl_seat");
            global_seat.extend_from_slice(&1u32.to_le_bytes());
            push_wl_packet(&mut reply, 2, 0, &global_seat);

            let mut global_mgr = Vec::new();
            global_mgr.extend_from_slice(&2u32.to_le_bytes());
            push_wl_string(&mut global_mgr, "zriver_status_manager_v1");
            global_mgr.extend_from_slice(&4u32.to_le_bytes());
            push_wl_packet(&mut reply, 2, 0, &global_mgr);

            // wl_callback(3).done(0) 与 wl_display(1).delete_id(3)
            push_wl_packet(&mut reply, 3, 0, &0u32.to_le_bytes());
            push_wl_packet(&mut reply, 1, 1, &3u32.to_le_bytes());
            server_sock.write_all(&reply).expect("write mock globals");
            server_sock.flush().expect("flush mock globals");

            let mut wire = Vec::new();
            server_sock
                .read_to_end(&mut wire)
                .expect("read client requests");
            let mut packets = Vec::new();
            let mut offset = 0usize;
            while offset + 8 <= wire.len() {
                let obj = u32::from_le_bytes([
                    wire[offset],
                    wire[offset + 1],
                    wire[offset + 2],
                    wire[offset + 3],
                ]);
                let word = u32::from_le_bytes([
                    wire[offset + 4],
                    wire[offset + 5],
                    wire[offset + 6],
                    wire[offset + 7],
                ]);
                let size = usize::try_from(word >> 16).expect("size");
                let opcode = u16::try_from(word & 0xffff).expect("opcode");
                assert!(size >= 8 && offset + size <= wire.len());
                packets.push((obj, opcode));
                offset += size;
            }
            packets
        });

        let conn = Connection::from_socket(client_sock).expect("connect over mock socket");
        let (globals, event_queue) =
            registry_queue_init::<WeirApp>(&conn).expect("registry init against mock server");
        let qh = event_queue.handle();

        let seat_state = SeatState::new(&globals, &qh);
        let seat = seat_state.seats().next().expect("mock wl_seat present");
        let seat_id = SeatId(seat.id().protocol_id());
        let river_status_manager: ZriverStatusManagerV1 = globals
            .bind(&qh, 1..=4, RiverStatusManagerData)
            .expect("bind zriver_status_manager_v1");
        let mgr_id = river_status_manager.id().protocol_id();

        let old_proxy =
            river_status_manager.get_river_seat_status(&seat, &qh, RiverSeatStatusData(seat_id));
        let old_id = old_proxy.id().protocol_id();
        let mut seat_statuses = HashMap::from([(
            seat_id,
            ActiveSeat {
                seat,
                proxy: old_proxy.clone(),
            },
        )]);
        assert!(is_active_seat_proxy(&seat_statuses, seat_id, &old_proxy));

        assert_eq!(
            rebind_seat_statuses(&river_status_manager, &qh, &mut seat_statuses),
            1
        );
        let new_proxy = seat_statuses
            .get(&seat_id)
            .expect("rebound seat entry")
            .proxy
            .clone();
        let new_id = new_proxy.id().protocol_id();
        assert_ne!(new_id, old_id);
        assert!(!is_active_seat_proxy(&seat_statuses, seat_id, &old_proxy));
        assert!(is_active_seat_proxy(&seat_statuses, seat_id, &new_proxy));

        conn.flush().expect("flush wayland requests");
        drop(seat_statuses);
        drop(river_status_manager);
        drop(seat_state);
        drop(globals);
        drop(event_queue);
        drop(conn);

        let packets = server_thread.join().expect("server thread join");
        let bind_count = packets
            .iter()
            .filter(|&&(obj, opcode)| obj == mgr_id && opcode == 2)
            .count();
        assert_eq!(bind_count, 2, "expected initial bind plus rebind request");
        assert!(
            packets.contains(&(old_id, 0)),
            "expected old zriver_seat_status_v1 proxy to send destroy"
        );
    }
}
