//! System menus, sheets and plot layers for the single Pulse window. A callback enqueues value
//! events, never borrows the app, and wakes CPUI even while sampling is paused.
use std::{
    cell::RefCell,
    ffi::{CStr, CString, c_char},
    sync::mpsc::{self, Receiver},
};

/// Open a directory or select a file in Finder. Does not execute the target.
pub fn show_in_finder(path: &str, directory: bool) -> bool {
    unsafe extern "C" {
        fn pulse_finder(path: *const c_char, directory: i32) -> i32;
    }
    if !path.starts_with('/') || path.chars().any(char::is_control) {
        return false;
    }
    let Ok(path) = CString::new(path) else {
        return false;
    };
    unsafe { pulse_finder(path.as_ptr(), i32::from(directory)) != 0 }
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum ConnectionAction {
    Reveal,
    Stop,
    Pin,
    Endpoints,
    LocalIp,
    LocalPort,
    RemoteIp,
    RemotePort,
    Pid,
    Name,
}

pub struct ConnectionMenu {
    pub pid: i32,
    pub live: bool,
    pub can_stop: bool,
    pub peer: bool,
    pub pinned: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Page(pulse_core::Page),
    Connections,
    Connection(ConnectionAction),
    Find,
    Info,
    Pause,
    Mine(bool),
    ShowList,
    ToggleTree,
    ToggleApps,
    FindCommand,
    RowInfo,
    RowCopyPid,
    RowCancel,
    RowStop,
    ExitDecision(u64, bool),
    Reset,
    Column(usize),
}
#[derive(Clone, Copy)]
pub enum Session {
    Settings,
    Mcp(bool),
    ShowMain,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct State {
    pub page: pulse_core::Page,
    pub connections: bool,
    pub selected: bool,
    pub paused: bool,
    pub mine: bool,
    pub tree: bool,
    pub apps: bool,
    pub theme: usize,
    pub columns: [bool; 10],
}

/// Logical canvas coordinates. A zero join starts a new measured run.
#[repr(C)]
pub struct PlotPoint {
    pub x: f32,
    pub y: f32,
    pub join: i32,
}

#[repr(C)]
pub struct Plot {
    pub generation: u64,
    pub series: i32,
    pub bounds: [f32; 4],
    pub rgb: [f32; 3],
    pub peak: f32,
    pub elapsed: f32,
    pub horizon: f32,
    pub speed: f32,
    pub cursor: i32,
}

unsafe extern "C" {
    fn pulse_plot(plot: *const Plot, points: *const PlotPoint, len: usize) -> i32;
    fn pulse_toolbar_install(
        send: extern "C" fn(i32, *const c_char),
        width: f32,
        height: f32,
    ) -> i32;
    fn pulse_window_size(width: *mut f32, height: *mut f32);
    fn pulse_toolbar_tracking() -> i32;
    fn pulse_toolbar_sync(
        selected: i32,
        paused: i32,
        mine: i32,
        theme: i32,
        columns: i32,
        tree: i32,
        apps: i32,
    );
    fn pulse_options_menu(x: f32, y: f32, columns: i32);
    fn pulse_toolbar_page(page: i32, names: *const *const c_char);
    fn pulse_row_menu(x: f32, y: f32, can_stop: i32) -> i32;
    fn pulse_connection_menu(
        x: f32,
        y: f32,
        pid: i32,
        live: i32,
        stop: i32,
        peer: i32,
        pinned: i32,
    ) -> i32;
    fn pulse_exit_sheet(
        id: u64,
        name: *const c_char,
        pid: i32,
        started: *const c_char,
        detail: i32,
    ) -> i32;
    fn pulse_status_enable(enabled: i32) -> i32;
    fn pulse_menu_only(enabled: i32);
    fn pulse_mcp_visit(client: *const c_char);
    fn pulse_mcp_confirm(upgrading: i32);
    fn pulse_copy_setup(prompt: i32) -> i32;
    fn pulse_recent_query() -> *const c_char;
    fn pulse_mcp_state(enabled: i32, failed: i32);
    fn pulse_settings_save_failed();
    fn pulse_status_update(
        state: *const c_char,
        cpu: *const c_char,
        memory: *const c_char,
        cpu_ratio: f64,
        memory_ratio: f64,
    );
    fn pulse_toolbar_detach();
}
struct Handler {
    actions: mpsc::Sender<Action>,
    session: mpsc::Sender<Session>,
    wake: Box<dyn Fn()>,
}
thread_local! {
    static HANDLER:RefCell<Option<Handler>>=const {RefCell::new(None)};
}

extern "C" fn send(tag: i32, text: *const c_char) {
    let session = match tag {
        8 => Some(Session::Settings),
        9 => Some(Session::ShowMain),
        10 | 11 => Some(Session::Mcp(tag == 10)),
        // A new client visit only invalidates the open settings view. Never
        // enqueue a copy of each visit or request an extra process sample.
        12 => {
            HANDLER.with_borrow(|slot| {
                if let Some(handle) = slot {
                    (handle.wake)()
                }
            });
            return;
        }
        _ => None,
    };
    if let Some(event) = session {
        HANDLER.with_borrow(|slot| {
            if let Some(handle) = slot
                && handle.session.send(event).is_ok()
            {
                (handle.wake)()
            }
        });
        return;
    }
    let event = match tag {
        1 => Action::Find,
        2 => Action::Info,
        3 => Action::Pause,
        5 | 6 => Action::Mine(tag == 6),
        7 => Action::Reset,
        49 => Action::ShowList,
        31..=39 => Action::Column((tag - 30) as usize),
        40 => Action::ToggleTree,
        41 => Action::ToggleApps,
        45 => Action::FindCommand,
        42 => Action::RowInfo,
        43 => Action::RowCopyPid,
        44 => Action::RowCancel,
        46 => Action::RowStop,
        65 => Action::Connections,
        70 => Action::Connection(ConnectionAction::Reveal),
        71 => Action::Connection(ConnectionAction::Stop),
        72 => Action::Connection(ConnectionAction::Pin),
        73 => Action::Connection(ConnectionAction::Endpoints),
        74 => Action::Connection(ConnectionAction::LocalIp),
        75 => Action::Connection(ConnectionAction::LocalPort),
        76 => Action::Connection(ConnectionAction::RemoteIp),
        77 => Action::Connection(ConnectionAction::RemotePort),
        78 => Action::Connection(ConnectionAction::Pid),
        79 => Action::Connection(ConnectionAction::Name),
        60..=64 => Action::Page(pulse_core::Page::ALL[(tag - 60) as usize]),
        47 | 48 if !text.is_null() => {
            // NSString's UTF8String is valid until this callback returns.
            let Ok(id) = unsafe { CStr::from_ptr(text) }.to_string_lossy().parse() else {
                return;
            };
            Action::ExitDecision(id, tag == 47)
        }
        _ => return,
    };
    HANDLER.with_borrow(|slot| {
        if let Some(handle) = slot
            && handle.actions.send(event).is_ok()
        {
            (handle.wake)()
        }
    });
}

/// Called on the IPC thread. The native side copies the name before dispatch.
pub fn mcp_visit(label: &str) {
    if let Ok(label) = CString::new(label) {
        unsafe { pulse_mcp_visit(label.as_ptr()) }
    }
}

pub struct Toolbar {
    events: Receiver<Action>,
    session: Receiver<Session>,
    last: Option<State>,
    _main: std::marker::PhantomData<std::rc::Rc<()>>,
}
impl Toolbar {
    pub fn plot(&self, plot: &Plot, points: &[PlotPoint]) -> bool {
        // Main-thread only. AppKit copies the geometry into paths synchronously.
        unsafe { pulse_plot(plot, points.as_ptr(), points.len()) != 0 }
    }
    pub fn install(size: (f32, f32), wake: impl Fn() + 'static) -> Option<Self> {
        // AppKit checks that this is the main thread and the Pulse window exists.
        if unsafe { pulse_toolbar_install(send, size.0, size.1) } == 0 {
            return None;
        }
        let (actions, events) = mpsc::channel();
        let (sender, session) = mpsc::channel();
        HANDLER.with_borrow_mut(|slot| {
            *slot = Some(Handler {
                actions,
                session: sender,
                wake: Box::new(wake),
            });
        });
        Some(Self {
            events,
            session,
            last: None,
            _main: std::marker::PhantomData,
        })
    }
    pub fn next_action(&self) -> Option<Action> {
        self.events.try_recv().ok()
    }
    pub fn next_session(&self) -> Option<Session> {
        self.session.try_recv().ok()
    }
    pub fn set_background(&self, enabled: bool) -> bool {
        unsafe { pulse_status_enable(enabled.into()) != 0 }
    }
    pub fn set_menu_only(&self, enabled: bool) {
        unsafe { pulse_menu_only(enabled.into()) }
    }
    pub fn confirm_mcp(&self, upgrading: bool) {
        unsafe { pulse_mcp_confirm(upgrading.into()) }
    }
    pub fn copy_setup(&self, prompt: bool) -> &'static str {
        match unsafe { pulse_copy_setup(prompt.into()) } {
            1 if prompt => "指令已复制",
            1 => "JSON 已复制",
            -1 => "未找到 pulse-mcp",
            _ => "复制失败，请重试",
        }
    }
    pub fn recent_query(&self) -> Option<String> {
        // Main-thread only. Copy the label before any other callback can change it.
        let ptr = unsafe { pulse_recent_query() };
        (!ptr.is_null()).then(|| {
            unsafe { CStr::from_ptr(ptr) }
                .to_string_lossy()
                .into_owned()
        })
    }
    pub fn set_mcp(&self, enabled: bool, failed: bool) {
        unsafe { pulse_mcp_state(enabled.into(), failed.into()) }
    }
    pub fn settings_save_failed(&self) {
        unsafe { pulse_settings_save_failed() }
    }
    pub fn status(&self, state: &str, cpu: &str, memory: &str, ratios: [Option<f64>; 2]) {
        if let [Ok(state), Ok(cpu), Ok(memory)] = [state, cpu, memory].map(CString::new) {
            // AppKit copies the strings synchronously. NaN means no measurement,
            // not 0% usage (e.g. the first CPU sample after a pause).
            let [load, used] = ratios.map(|v| v.unwrap_or(f64::NAN));
            unsafe {
                pulse_status_update(state.as_ptr(), cpu.as_ptr(), memory.as_ptr(), load, used)
            }
        }
    }
    pub fn detach(&mut self) {
        unsafe { pulse_toolbar_detach() }
        self.last = None;
        self.events.try_iter().for_each(drop);
    }
    pub fn reattach(&mut self, size: (f32, f32)) -> bool {
        if unsafe { pulse_toolbar_install(send, size.0, size.1) } == 0 {
            return false;
        }
        // CPUI can render the first frame before reattach. Its cached state
        // hasn't been applied to the new window or column menus yet.
        if let Some(state) = self.last.take() {
            self.sync(state);
        }
        true
    }
    pub fn tracking(&self) -> bool {
        unsafe { pulse_toolbar_tracking() != 0 }
    }
    pub fn window_size(&self, previous: (f32, f32)) -> (f32, f32) {
        let (mut width, mut height) = previous;
        unsafe { pulse_window_size(&mut width, &mut height) };
        (width, height)
    }
    pub fn options_menu(&self, x: f32, y: f32) {
        unsafe { pulse_options_menu(x, y, 0) }
    }
    pub fn columns_menu(&self, x: f32, y: f32) {
        unsafe { pulse_options_menu(x, y, 1) }
    }
    pub fn row_menu(&self, x: f32, y: f32, can_stop: bool) -> bool {
        unsafe { pulse_row_menu(x, y, can_stop.into()) != 0 }
    }
    pub fn connection_menu(&self, x: f32, y: f32, m: ConnectionMenu) -> bool {
        unsafe {
            pulse_connection_menu(
                x,
                y,
                m.pid,
                m.live.into(),
                m.can_stop.into(),
                m.peer.into(),
                m.pinned.into(),
            ) != 0
        }
    }
    pub fn exit_sheet(&self, id: u64, name: &str, pid: i32, started: &str, detail: bool) -> bool {
        let (Ok(name), Ok(started)) = (CString::new(name), CString::new(started)) else {
            return false;
        };
        // The alert copies both strings and returns only the request ID.
        unsafe { pulse_exit_sheet(id, name.as_ptr(), pid, started.as_ptr(), detail.into()) != 0 }
    }
    pub fn sync(&mut self, state: State) {
        if self.last == Some(state) {
            return;
        }
        if self
            .last
            .is_none_or(|old| old.connections != state.connections || old.page != state.page)
        {
            let names = state
                .page
                .columns()
                .map(|c| CString::new(c.title()).unwrap());
            let ptrs = names.each_ref().map(|s| s.as_ptr());
            unsafe {
                pulse_toolbar_page(
                    if state.connections {
                        5
                    } else {
                        state.page as i32
                    },
                    ptrs.as_ptr(),
                )
            }
        }
        let mask = state
            .columns
            .iter()
            .enumerate()
            .fold(0, |bits, (i, &on)| bits | ((on as i32) << i));
        unsafe {
            pulse_toolbar_sync(
                state.selected.into(),
                state.paused.into(),
                state.mine.into(),
                state.theme as i32,
                mask,
                state.tree.into(),
                state.apps.into(),
            )
        }
        self.last = Some(state);
    }
}
impl Drop for Toolbar {
    fn drop(&mut self) {
        self.detach();
        self.set_background(false);
        HANDLER.with_borrow_mut(|slot| *slot = None);
    }
}
