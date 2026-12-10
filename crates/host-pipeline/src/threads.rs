//! Thread contracts the native hosts rely on, checked at compile time.

const fn send_sync<T: Send + Sync>() {}
const fn send<T: Send>() {}

const _: () = {
    send_sync::<alpha2_engine::EngineProject>();
    send_sync::<alpha2_engine::Exporter>();
    send_sync::<alpha2_render::Renderer>();
    send_sync::<alpha2_render::CpuRenderer>();
    send::<alpha2_engine::Player>();
};
