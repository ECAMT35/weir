//! Wayland 运行时：`calloop` 单线程事件循环 + `smithay-client-toolkit` + `river-classic` 协议接入。

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use calloop::EventLoop;
use calloop::signals::{Signal, Signals};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputData, OutputHandler, OutputInfo, OutputState};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::registry_handlers;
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
use wayland_client::protocol::{wl_output, wl_seat, wl_shm, wl_surface};
use wayland_client::{Connection, Proxy, QueueHandle};

use crate::RunOptions;
use crate::config;
use crate::engine::BarEngine;
use crate::error::WeirError;
use crate::model::{BarConfig, BarFrame, BarPosition, CompositorEvent, OutputId, SeatId, TagMask};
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

    let mut event_loop: EventLoop<WeirApp> = EventLoop::try_new()
        .map_err(|err| WeirError::Wayland(format!("创建 calloop 事件循环失败: {err}")))?;

    WaylandSource::new(conn.clone(), event_queue)
        .insert(event_loop.handle())
        .map_err(|err| WeirError::Wayland(format!("挂载 Wayland 事件源失败: {err}")))?;

    let sighup_source = Signals::new(&[Signal::SIGHUP])
        .map_err(|err| WeirError::Wayland(format!("注册 SIGHUP 信号源失败: {err}")))?;
    event_loop
        .handle()
        .insert_source(sighup_source, |event, _, app| {
            if event.signal() == Signal::SIGHUP {
                app.reload_config();
            }
        })
        .map_err(|err| WeirError::Wayland(format!("挂载 SIGHUP 事件源失败: {err}")))?;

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
        config_path: options.config,
        cli_fifo: options.fifo,
        engine,
        renderer: BarRenderer::new(),
        status_input: StatusInputController::new(event_loop.handle()),
        bars: HashMap::new(),
        seat_statuses: HashMap::new(),
    };

    let initial_seats: Vec<_> = app.seat_state.seats().collect();
    for seat in &initial_seats {
        app.bind_seat_status(&qh, seat);
    }

    status_input::attach_status_input(&mut app, initial_fifo.as_deref())?;

    info!("Weir 已初始化 Wayland 连接、StatusLine 输入源与 calloop 事件循环");

    event_loop
        .run(None, &mut app, |app| {
            app.redraw_if_dirty();
        })
        .map_err(|err| WeirError::Wayland(format!("calloop 事件循环异常退出: {err}")))?;

    Ok(())
}

/// 已挂载到单个 **Output** 的 **Bar** 实例状态。
struct ActiveBar {
    output_id: OutputId,
    wl_output: wl_output::WlOutput,
    river_status: ZriverOutputStatusV1,
    layer: LayerSurface,
    pool: SlotPool,
    active_buffer: Option<Buffer>,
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
        let Ok(width_i32) = i32::try_from(self.width) else {
            return false;
        };
        let Ok(height_i32) = i32::try_from(self.height) else {
            return false;
        };
        let stride = width_i32.saturating_mul(4);

        let (buffer, canvas) =
            match self
                .pool
                .create_buffer(width_i32, height_i32, stride, wl_shm::Format::Argb8888)
            {
                Ok(pair) => pair,
                Err(err) => {
                    warn!("分配 wl_shm 双缓冲槽位失败: {err}");
                    return false;
                }
            };

        if let Err(err) = renderer.render_into_argb8888(frame, config, canvas) {
            warn!("光栅化 Bar 帧失败: {err}");
            return false;
        }

        if let Err(err) = buffer.attach_to(self.layer.wl_surface()) {
            warn!("附加 wl_buffer 到 surface 失败: {err}");
            return false;
        }

        self.layer
            .wl_surface()
            .damage_buffer(0, 0, width_i32, height_i32);
        self.layer.commit();
        self.active_buffer = Some(buffer);
        true
    }
}

impl Drop for ActiveBar {
    fn drop(&mut self) {
        self.river_status.destroy();
    }
}

struct ActiveSeat {
    proxy: ZriverSeatStatusV1,
}

impl Drop for ActiveSeat {
    fn drop(&mut self) {
        self.proxy.destroy();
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
    config_path: Option<PathBuf>,
    cli_fifo: Option<PathBuf>,
    engine: BarEngine,
    renderer: BarRenderer,
    status_input: StatusInputController<Self>,
    bars: HashMap<OutputId, ActiveBar>,
    seat_statuses: HashMap<SeatId, ActiveSeat>,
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
            if !self.bars.contains_key(&output_id) {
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

        let initial_pool_bytes = (initial_width as usize)
            .saturating_mul(bar_height as usize)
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
        apply_layer_geometry(&layer, self.engine.config(), bar_height);

        info!(
            output_id = output_id.0,
            output_name = info.name.as_deref().unwrap_or("<unnamed>"),
            bar_height,
            "已在 Output 上挂载 Bar"
        );

        self.bars.insert(
            output_id,
            ActiveBar {
                output_id,
                wl_output: output.clone(),
                river_status,
                layer,
                pool,
                active_buffer: None,
                width: initial_width,
                height: bar_height,
                configured: false,
                dirty: false,
            },
        );
    }

    fn reload_config(&mut self) {
        if let Err(err) = reload_engine_config(&mut self.engine, self.config_path.as_deref()) {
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
        self.seat_statuses.insert(seat_id, ActiveSeat { proxy });
        debug!(seat_id = seat_id.0, "已绑定 zriver_seat_status_v1");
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
        _proxy: &ZriverSeatStatusV1,
        event: zriver_seat_status_v1::Event,
        _conn: &Connection,
        _qh: &QueueHandle<WeirApp>,
    ) {
        let seat_id = self.0;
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

impl CompositorHandler for WeirApp {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_factor: i32,
    ) {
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
        _qh: &QueueHandle<Self>,
        _seat: wl_seat::WlSeat,
        _capability: Capability,
    ) {
    }

    fn remove_capability(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _seat: wl_seat::WlSeat,
        _capability: Capability,
    ) {
    }

    fn remove_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        let seat_id = SeatId(seat.id().protocol_id());
        self.seat_statuses.remove(&seat_id);
        self.apply_seat_event(CompositorEvent::SeatRemoved { seat_id });
        debug!(seat_id = seat_id.0, "已移除 Seat 及状态监听");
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
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::model::BarPosition;

    #[test]
    fn reload_engine_config_updates_valid_and_preserves_old_on_invalid() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("weir-reload-test-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("config.toml");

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

        let _ = fs::remove_dir_all(&dir);
    }
}
