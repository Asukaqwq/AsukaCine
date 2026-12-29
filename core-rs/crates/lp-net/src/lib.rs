//! 数据面网络层：本地图片代理（localserve + 多源演员头像 + 缩图）、CF 优选反代/测速、
//! 多线程流式环形预取代理（prefetch）、详情页预热（preload）与 HLS 代理（hlsproxy）。

pub mod actor_avatar;
pub mod cf;
pub mod hlsproxy;
pub mod localserve;
pub mod prefetch;
pub mod preload;
pub mod resize;
