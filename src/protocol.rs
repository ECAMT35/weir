//! `river-classic` 专属 Wayland 协议绑定（编译期由 XML 生成）。

pub mod river_status {
    //! `river-status-unstable-v1` 协议客户端绑定。
    use wayland_client;
    use wayland_client::protocol::*;

    pub mod __interfaces {
        use wayland_client::backend as wayland_backend;
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("./protocols/river-status-unstable-v1.xml");
    }

    use self::__interfaces::*;
    wayland_scanner::generate_client_code!("./protocols/river-status-unstable-v1.xml");
}

pub mod river_control {
    //! `river-control-unstable-v1` 协议客户端绑定。
    use wayland_client;
    use wayland_client::protocol::*;

    pub mod __interfaces {
        use wayland_client::backend as wayland_backend;
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("./protocols/river-control-unstable-v1.xml");
    }

    use self::__interfaces::*;
    wayland_scanner::generate_client_code!("./protocols/river-control-unstable-v1.xml");
}
