//! Labels describe the function of a process, not a particular tab or extension.
pub fn candidate(name: &str) -> bool {
    name.contains(" Helper")
        || name.starts_with("FirefoxCP ")
        || name.starts_with("com.apple.WebKit.")
        || matches!(name, "plugin-container" | "firefox" | "Electron")
}

pub fn webkit(name: &str) -> Option<&'static str> {
    match name {
        "com.apple.WebKit.WebContent" => Some("网页渲染"),
        "com.apple.WebKit.Networking" => Some("网络服务"),
        "com.apple.WebKit.GPU" => Some("GPU 加速"),
        _ => None,
    }
}

pub fn classify(argv: &[Vec<u8>]) -> Option<&'static str> {
    let (_, args) = argv.split_first()?;
    let args = args.split(|a| a == b"--").next()?;
    let has = |flag: &[u8]| args.iter().any(|a| a == flag);
    let prefix = |p: &[u8]| args.iter().any(|a| a.starts_with(p));
    if has(b"-contentproc") && (has(b"-parentBuildID") || has(b"-ipcHandle")) {
        return Some(match args.last()?.as_slice() {
            b"tab" => "网页渲染",
            b"gpu" => "GPU 加速",
            b"socket" => "网络服务",
            b"rdd" => "媒体解码",
            b"utility" => "辅助服务",
            b"gmplugin" => "媒体插件",
            _ => return None,
        });
    }
    // A generic --type flag is not enough: require a second engine-specific hint.
    let value = |key: &[u8]| {
        let mut values = args.iter().filter_map(|a| a.strip_prefix(key));
        let first = values.next()?;
        values.all(|v| v == first).then_some(first)
    };
    let kind = value(b"--type=")?;
    let service = value(b"--utility-sub-type=");
    let extension = has(b"--extension-process");
    if !(prefix(b"--renderer-client-id=")
        || prefix(b"--gpu-preferences=")
        || prefix(b"--field-trial-handle=")
        || prefix(b"--mojo-platform-channel-handle=")
        || (extension && kind == b"renderer")
        || (kind == b"utility" && service.is_some_and(|s| s.windows(7).any(|w| w == b".mojom."))))
    {
        return None;
    }
    Some(match kind {
        b"renderer" if extension => "扩展程序",
        b"renderer" => "渲染进程",
        b"gpu-process" => "GPU 加速",
        b"utility" => match service? {
            b"network.mojom.NetworkService" => "网络服务",
            b"storage.mojom.StorageService" => "存储服务",
            b"audio.mojom.AudioService" => "音频服务",
            b"video_capture.mojom.VideoCaptureService" => "视频采集",
            b"data_decoder.mojom.DataDecoderService" => "数据解码",
            b"node.mojom.NodeService" => "Node.js 服务",
            _ => "辅助服务",
        },
        _ => return None,
    })
}

use crate::{Process, ProcessKey, Snapshot};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

// Only labels, never arguments. An exec can change the name without changing PID.
#[derive(Default, Clone)]
pub struct Labels(Arc<Mutex<HashMap<ProcessKey, Label>>>);
struct Label {
    uid: u32,
    name: crate::ProcessName,
    value: &'static str,
}
impl Label {
    fn valid(&self, p: &Process) -> bool {
        p.uid == Ok(self.uid) && p.name.as_deref() == Ok(self.name.as_str())
    }
}
impl Labels {
    pub fn get(&self, p: &Process) -> Option<&'static str> {
        let name = p.name.as_deref().ok()?;
        webkit(name).or_else(|| {
            self.0
                .lock()
                .unwrap()
                .get(&p.key)
                .filter(|l| l.valid(p))
                .map(|l| l.value)
        })
    }
    pub fn insert(&self, p: &Process, value: &'static str) {
        if p.key.reliable()
            && let (Ok(uid), Ok(name)) = (p.uid, p.name.as_ref())
        {
            self.0.lock().unwrap().insert(
                p.key,
                Label {
                    uid,
                    name: name.clone(),
                    value,
                },
            );
        }
    }
    pub fn retain(&self, s: &Snapshot) {
        self.0
            .lock()
            .unwrap()
            .retain(|k, v| s.get(*k).is_some_and(|p| v.valid(p)));
    }
    pub fn clear(&self) {
        *self.0.lock().unwrap() = HashMap::new();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn role(text: &str) -> Option<&'static str> {
        classify(
            &text
                .split_ascii_whitespace()
                .map(|s| s.as_bytes().to_vec())
                .collect::<Vec<_>>(),
        )
    }
    #[test]
    fn engine_hints_and_ambiguity() {
        assert_eq!(
            role("browser --type=renderer --extension-process"),
            Some("扩展程序")
        );
        assert_eq!(
            role("electron --type=renderer --renderer-client-id=42"),
            Some("渲染进程")
        );
        assert_eq!(
            role("electron --type=gpu-process --gpu-preferences=x"),
            Some("GPU 加速")
        );
        assert_eq!(
            role("helper --type=utility --utility-sub-type=network.mojom.NetworkService"),
            Some("网络服务")
        );
        assert_eq!(
            role("helper --type=utility --utility-sub-type=node.mojom.NodeService"),
            Some("Node.js 服务")
        );
        assert_eq!(
            role("gecko -contentproc -parentBuildID 123 socket"),
            Some("网络服务")
        );
        assert_eq!(webkit("com.apple.WebKit.WebContent"), Some("网页渲染"));
        assert_eq!(
            role("npm run dev -- --type=renderer --extension-process"),
            None
        );
        assert_eq!(role("other --type=renderer"), None);
        assert_eq!(
            role("other --type=renderer --type=gpu-process --extension-process"),
            None
        );
        assert_eq!(role("other -contentproc tab"), None);
    }
}
