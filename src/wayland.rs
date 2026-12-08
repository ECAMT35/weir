//! Wayland 运行时：`calloop` 单线程事件循环 + `smithay-client-toolkit` + `river-classic` 协议接入。

use std::num::NonZeroU32;

use calloop::{EventLoop, LoopSignal};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::registry_handlers;
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
};
use smithay_client_toolkit::shm::slot::{Buffer, SlotPool};
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{delegate_dispatch2, delegate_registry, dispatch2::Dispatch2};
use tracing::{debug, info, warn};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_output, wl_shm, wl_surface};
use wayland_client::{Connection, QueueHandle};

use crate::engine::BarEngine;
use crate::error::WeirError;
use crate::model::{BarConfig, BarFrame, CompositorEvent, OutputId, TagMask};
use crate::protocol::river_status::zriver_output_status_v1::{self, ZriverOutputStatusV1};
use crate::protocol::river_status::zriver_status_manager_v1::{self, ZriverStatusManagerV1};
use crate::render::BarRenderer;

/// 启动 `Weir` Wayland 状态栏主循环（零配置默认值）。
pub(crate) fn run_default() -> Result<(), WeirError> {
    let config = BarConfig::default();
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
    let loop_signal = event_loop.get_signal();

    WaylandSource::new(conn.clone(), event_queue)
        .insert(event_loop.handle())
        .map_err(|err| WeirError::Wayland(format!("挂载 Wayland 事件源失败: {err}")))?;

    let mut app = WeirApp {
        conn,
        loop_signal,
        registry_state: RegistryState::new(&globals),
        output_state: OutputState::new(&globals, &qh),
        compositor,
        layer_shell,
        shm,
        river_status_manager,
        engine: BarEngine::new(config),
        renderer: BarRenderer::new(),
        active_bar: None,
        exit: false,
    };

    info!("Weir 已初始化 Wayland 连接与 calloop 事件循环");

    event_loop
        .run(None, &mut app, |app| {
            app.redraw_if_dirty();
            if app.exit {
                app.loop_signal.stop();
            }
        })
        .map_err(|err| WeirError::Wayland(format!("calloop 事件循环异常退出: {err}")))?;

    Ok(())
}

/// 已挂载到首个可用 **Output** 的 **Bar** 实例状态。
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
    /// 仅当表面已完成 configure 且处于脏状态时向 `wl_shm` 渲染并提交一帧。
    fn present(&mut self, engine: &BarEngine, renderer: &mut BarRenderer, conn: &Connection) {
        if !self.configured || !self.dirty || self.width == 0 || self.height == 0 {
            return;
        }

        let Some(frame) = engine.build_frame(self.output_id, self.width, self.height, renderer)
        else {
            return;
        };

        if self.commit_frame(&frame, engine.config(), renderer) {
            self.dirty = false;
            if let Err(err) = conn.flush() {
                warn!("刷新 Wayland 请求队列失败: {err}");
            }
        }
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

struct WeirApp {
    conn: Connection,
    loop_signal: LoopSignal,
    registry_state: RegistryState,
    output_state: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    river_status_manager: ZriverStatusManagerV1,
    engine: BarEngine,
    renderer: BarRenderer,
    active_bar: Option<ActiveBar>,
    exit: bool,
}

impl WeirApp {
    /// 挂载一个 **Bar** 到指定 `wl_output`（仅当当前尚未挂载时调用）。
    fn mount_bar_on_output(&mut self, qh: &QueueHandle<Self>, output: &wl_output::WlOutput) {
        let Some(info) = self.output_state.info(output) else {
            return;
        };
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

        self.engine
            .apply_event(CompositorEvent::OutputAdded { output_id });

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
        layer.set_anchor(Anchor::TOP | Anchor::LEFT | Anchor::RIGHT);
        layer.set_size(0, bar_height);
        layer.set_exclusive_zone(i32::try_from(bar_height).unwrap_or(i32::MAX));
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();

        info!(
            output_id = output_id.0,
            bar_height, "已在首个可用 Output 上挂载 Bar"
        );

        self.active_bar = Some(ActiveBar {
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
        });
    }

    fn redraw_if_dirty(&mut self) {
        if let Some(bar) = self.active_bar.as_mut() {
            bar.present(&self.engine, &mut self.renderer, &self.conn);
        }
    }

    fn unmount_active_bar(&mut self) {
        if let Some(bar) = self.active_bar.take() {
            self.engine.apply_event(CompositorEvent::OutputRemoved {
                output_id: bar.output_id,
            });
            debug!(output_id = bar.output_id.0, "已卸载 Bar");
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
        if let Some(bar) = state.active_bar.as_mut()
            && bar.output_id == output_id
        {
            bar.dirty = true;
        }
    }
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
        if self.active_bar.is_none() {
            self.mount_bar_on_output(qh, &output);
        }
    }

    fn update_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }

    fn output_destroyed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        if self
            .active_bar
            .as_ref()
            .is_some_and(|bar| bar.wl_output == output)
        {
            self.unmount_active_bar();
            self.exit = true;
        }
    }
}

impl LayerShellHandler for WeirApp {
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, layer: &LayerSurface) {
        if self
            .active_bar
            .as_ref()
            .is_some_and(|bar| bar.layer.wl_surface() == layer.wl_surface())
        {
            self.unmount_active_bar();
            self.exit = true;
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
        let Some(bar) = self.active_bar.as_mut() else {
            return;
        };
        if bar.layer.wl_surface() != layer.wl_surface() {
            return;
        }

        if let Some(w) = NonZeroU32::new(configure.new_size.0) {
            bar.width = w.get();
        }
        if let Some(h) = NonZeroU32::new(configure.new_size.1) {
            bar.height = h.get();
        }
        bar.configured = true;
        bar.dirty = true;
        debug!(
            width = bar.width,
            height = bar.height,
            "LayerSurface 配置完成"
        );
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

    registry_handlers![OutputState];
}

delegate_registry!(WeirApp);
delegate_dispatch2!(WeirApp);
