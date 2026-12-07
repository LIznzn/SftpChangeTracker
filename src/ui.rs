#![allow(unsafe_op_in_unsafe_fn)]

use std::{
    ffi::c_void,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result};
use chrono::{DateTime, Local, Utc};
use tokio_util::sync::CancellationToken;
use windows::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{
            CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, COLOR_WINDOW, CreateFontW, DEFAULT_CHARSET,
            DEFAULT_PITCH, DeleteObject, FF_DONTCARE, FW_NORMAL, HBRUSH, HFONT, HGDIOBJ,
            OUT_DEFAULT_PRECIS, UpdateWindow,
        },
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, CoUninitialize,
            },
            LibraryLoader::GetModuleHandleW,
        },
        UI::{
            Controls::{
                BST_CHECKED, BST_UNCHECKED, ICC_LISTVIEW_CLASSES, ICC_PROGRESS_CLASS,
                INITCOMMONCONTROLSEX, InitCommonControlsEx, LIST_VIEW_ITEM_STATE_FLAGS, LVCF_TEXT,
                LVCF_WIDTH, LVCOLUMNW, LVIF_TEXT, LVIS_STATEIMAGEMASK, LVITEMW, LVM_DELETEALLITEMS,
                LVM_GETITEMSTATE, LVM_INSERTCOLUMNW, LVM_INSERTITEMW, LVM_SETEXTENDEDLISTVIEWSTYLE,
                LVM_SETITEMSTATE, LVM_SETITEMW, LVS_EX_CHECKBOXES, LVS_EX_DOUBLEBUFFER,
                LVS_EX_FULLROWSELECT, LVS_REPORT, LVS_SHOWSELALWAYS, WC_LISTVIEWW,
            },
            Input::KeyboardAndMouse::{EnableWindow, GetFocus, GetKeyState, VK_CONTROL},
            Shell::{
                FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileDialog, IFileOpenDialog,
                SIGDN_FILESYSPATH,
            },
            WindowsAndMessaging::{
                AppendMenuW, BM_GETCHECK, BM_SETCHECK, BN_CLICKED, BS_AUTOCHECKBOX,
                BS_DEFPUSHBUTTON, CB_ADDSTRING, CB_GETCURSEL, CB_RESETCONTENT, CB_SETCURSEL,
                CBS_DROPDOWNLIST, CREATESTRUCTW, CW_USEDEFAULT, CreatePopupMenu, CreateWindowExW,
                DefWindowProcW, DestroyMenu, DispatchMessageW, EN_CHANGE, ES_AUTOHSCROLL,
                ES_PASSWORD, GWLP_USERDATA, GetClientRect, GetMessageW, GetWindowLongPtrW,
                GetWindowTextLengthW, GetWindowTextW, HMENU, IDC_ARROW, IDYES, LoadCursorW,
                MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_ICONWARNING, MB_OK, MB_YESNO,
                MF_STRING, MSG, MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassW,
                SW_SHOW, SWP_NOZORDER, SendMessageW, SetWindowLongPtrW, SetWindowPos,
                SetWindowTextW, ShowWindow, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON,
                TrackPopupMenu, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE,
                WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY, WM_KEYDOWN, WM_NCCREATE, WM_SETFONT,
                WM_SIZE, WNDCLASSW, WS_BORDER, WS_CHILD, WS_CLIPCHILDREN, WS_EX_CLIENTEDGE,
                WS_OVERLAPPEDWINDOW, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
            },
        },
    },
    core::{Interface, PCWSTR, PWSTR, w},
};

use crate::{
    config::{self, AppConfig, ConnectionConfig},
    diff::{self, DiffEntry, DiffStatus},
    path_encoding::RemoteEncoding,
    sftp::{self, DownloadRequest, DownloadResult, HostKeyInfo, TransferProgress},
    snapshot::{self, Snapshot, SnapshotCompleteness, SnapshotMeta},
};

const WINDOW_CLASS: PCWSTR = w!("SftpChangeTrackerWindow");
const WM_APP_PROGRESS: u32 = WM_APP + 1;
const WM_APP_COMPLETE: u32 = WM_APP + 2;

const ID_HOST: i32 = 101;
const ID_PORT: i32 = 102;
const ID_USER: i32 = 103;
const ID_PASSWORD: i32 = 104;
const ID_ROOT: i32 = 105;
const ID_ENCODING: i32 = 106;
const ID_IGNORE_KEY: i32 = 107;
const ID_SAVE: i32 = 108;
const ID_TEST: i32 = 109;
const ID_BASELINE: i32 = 110;
const ID_SCAN: i32 = 111;
const ID_CANCEL: i32 = 112;
const ID_DELETE_HISTORY: i32 = 113;
const ID_FILTER: i32 = 114;
const ID_SEARCH: i32 = 115;
const ID_DOWNLOAD: i32 = 116;
const ID_LIST: i32 = 117;
const ID_LEGACY_SSH: i32 = 118;
const ID_SELECT_ALL: i32 = 119;
const ID_INVERT_SELECTION: i32 = 120;
const ID_CLEAR_SELECTION: i32 = 121;
const ID_CONTEXT_DOWNLOAD: usize = 9000;
const ID_CONTEXT_DOWNLOAD_I32: i32 = 9000;

#[derive(Clone)]
struct BaselineChoice {
    meta: SnapshotMeta,
    compatible: bool,
}

#[derive(Clone)]
struct UiRow {
    checked: bool,
    status: Option<DiffStatus>,
    status_label: String,
    path_display: String,
    path_raw: Vec<u8>,
    size: Option<u64>,
    modified_unix: Option<u32>,
    downloadable: bool,
    note: String,
}

enum WorkerMessage {
    Test(Result<(), String>),
    Scan {
        config: ConnectionConfig,
        result: Result<Box<Snapshot>, String>,
    },
    Download(Result<DownloadResult, String>),
}

#[derive(Clone, Copy)]
enum SelectionAction {
    SelectAll,
    Invert,
    Clear,
}

struct AppState {
    hwnd: HWND,
    font: HFONT,
    host: HWND,
    port: HWND,
    username: HWND,
    password: HWND,
    remote_root: HWND,
    encoding: HWND,
    ignore_key: HWND,
    legacy_ssh: HWND,
    save_button: HWND,
    test_button: HWND,
    baseline: HWND,
    scan_button: HWND,
    cancel_button: HWND,
    delete_history_button: HWND,
    filter: HWND,
    search: HWND,
    select_all_button: HWND,
    invert_selection_button: HWND,
    clear_selection_button: HWND,
    download_button: HWND,
    list: HWND,
    summary: HWND,
    status: HWND,
    config_path: PathBuf,
    data_dir: PathBuf,
    app_config: AppConfig,
    baseline_choices: Vec<BaselineChoice>,
    rows: Vec<UiRow>,
    visible_rows: Vec<usize>,
    result_config: Option<ConnectionConfig>,
    cancel: Option<CancellationToken>,
    busy: bool,
}

pub fn run() -> Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .context("COM初始化失败")?;
        let controls = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES | ICC_PROGRESS_CLASS,
        };
        let _ = InitCommonControlsEx(&controls);

        let module = GetModuleHandleW(None).context("无法取得模块句柄")?;
        let instance = HINSTANCE(module.0);
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: WINDOW_CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH((COLOR_WINDOW.0 as usize + 1) as *mut c_void),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            anyhow::bail!("无法注册窗口类");
        }

        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            WINDOW_CLASS,
            w!("SFTP 文件变化扫描器"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1280,
            900,
            None,
            None,
            Some(instance),
            None,
        )?;

        let data_dir = config::data_dir()?;
        fs::create_dir_all(data_dir.join("snapshots"))?;
        fs::create_dir_all(data_dir.join("reports"))?;
        let config_path = data_dir.join("config.toml");
        let app_config = config::load(&config_path).unwrap_or_default();
        let mut state = Box::new(AppState::new(hwnd, data_dir, config_path, app_config)?);
        state.load_controls_from_config();
        state.refresh_history()?;
        state.refresh_list();
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = UpdateWindow(hwnd);
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            if message.message == WM_KEYDOWN
                && message.wParam.0 == b'A' as usize
                && GetKeyState(VK_CONTROL.0 as i32) < 0
            {
                let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AppState;
                if !pointer.is_null() && GetFocus() == (*pointer).list {
                    (*pointer).set_visible_checks(SelectionAction::SelectAll);
                    continue;
                }
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        CoUninitialize();
    }
    Ok(())
}

impl AppState {
    unsafe fn new(
        hwnd: HWND,
        data_dir: PathBuf,
        config_path: PathBuf,
        app_config: AppConfig,
    ) -> Result<Self> {
        let font = CreateFontW(
            -19,
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            w!("Microsoft YaHei UI"),
        );
        anyhow::ensure!(!font.0.is_null(), "无法创建界面字体");
        let label = |text: &str, x, y, width| {
            create_control(
                hwnd,
                w!("STATIC"),
                text,
                WS_CHILD | WS_VISIBLE,
                WINDOW_EX_STYLE::default(),
                x,
                y,
                width,
                26,
                0,
            )
        };
        let edit = |id, x, y, width, extra| {
            create_control(
                hwnd,
                w!("EDIT"),
                "",
                WS_CHILD
                    | WS_VISIBLE
                    | WS_TABSTOP
                    | WS_BORDER
                    | WINDOW_STYLE(ES_AUTOHSCROLL as u32)
                    | extra,
                WS_EX_CLIENTEDGE,
                x,
                y,
                width,
                30,
                id,
            )
        };
        let button = |id, text: &str, x, y, width| {
            create_control(
                hwnd,
                w!("BUTTON"),
                text,
                WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                WINDOW_EX_STYLE::default(),
                x,
                y,
                width,
                32,
                id,
            )
        };

        let server_label = label("服务器", 16, 20, 76)?;
        let host = edit(ID_HOST, 92, 16, 210, Default::default())?;
        let port_label = label("端口", 316, 20, 48)?;
        let port = edit(ID_PORT, 364, 16, 72, Default::default())?;
        let user_label = label("用户名", 450, 20, 62)?;
        let username = edit(ID_USER, 512, 16, 168, Default::default())?;
        let password_label = label("密码", 694, 20, 52)?;
        let password = edit(ID_PASSWORD, 746, 16, 210, WINDOW_STYLE(ES_PASSWORD as u32))?;
        let save_button = button(ID_SAVE, "保存配置", 978, 15, 105)?;
        let test_button = button(ID_TEST, "测试连接", 1095, 15, 105)?;

        let remote_root_label = label("远程目录", 16, 61, 76)?;
        let remote_root = edit(ID_ROOT, 92, 57, 420, Default::default())?;
        let encoding_label = label("编码", 528, 61, 52)?;
        let encoding = create_control(
            hwnd,
            w!("COMBOBOX"),
            "",
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
            WINDOW_EX_STYLE::default(),
            580,
            57,
            105,
            200,
            ID_ENCODING,
        )?;
        combo_add(encoding, "UTF-8");
        combo_add(encoding, "GBK");
        let ignore_key = create_control(
            hwnd,
            w!("BUTTON"),
            "忽略服务器证书校验（SSH主机密钥）",
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
            WINDOW_EX_STYLE::default(),
            710,
            57,
            275,
            30,
            ID_IGNORE_KEY,
        )?;
        let legacy_ssh = create_control(
            hwnd,
            w!("BUTTON"),
            "兼容旧SSH弱算法（有安全风险）",
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
            WINDOW_EX_STYLE::default(),
            985,
            57,
            280,
            30,
            ID_LEGACY_SSH,
        )?;

        let baseline_label = label("对比基准", 16, 104, 76)?;
        let baseline = create_control(
            hwnd,
            w!("COMBOBOX"),
            "",
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_VSCROLL | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
            WINDOW_EX_STYLE::default(),
            92,
            100,
            475,
            280,
            ID_BASELINE,
        )?;
        let scan_button = create_control(
            hwnd,
            w!("BUTTON"),
            "开始扫描",
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
            WINDOW_EX_STYLE::default(),
            584,
            99,
            100,
            32,
            ID_SCAN,
        )?;
        let cancel_button = button(ID_CANCEL, "取消", 696, 99, 76)?;
        let delete_history_button = button(ID_DELETE_HISTORY, "删除所选记录", 784, 99, 132)?;
        let filter_label = label("筛选", 930, 104, 48)?;
        let filter = create_control(
            hwnd,
            w!("COMBOBOX"),
            "",
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
            WINDOW_EX_STYLE::default(),
            978,
            100,
            105,
            220,
            ID_FILTER,
        )?;
        for value in ["变化项", "全部", "新增", "删除", "修改", "未知"] {
            combo_add(filter, value);
        }
        SendMessageW(filter, CB_SETCURSEL, Some(WPARAM(0)), None);
        let search_label = label("路径搜索", 1098, 104, 76)?;
        let search = edit(ID_SEARCH, 1174, 100, 90, Default::default())?;

        let summary = label("尚未扫描", 16, 151, 650)?;
        let select_all_button = button(ID_SELECT_ALL, "全选", 690, 144, 82)?;
        let invert_selection_button = button(ID_INVERT_SELECTION, "反选", 784, 144, 82)?;
        let clear_selection_button = button(ID_CLEAR_SELECTION, "清空", 878, 144, 82)?;
        let download_button = button(ID_DOWNLOAD, "下载勾选文件", 972, 144, 150)?;
        let list = CreateWindowExW(
            WS_EX_CLIENTEDGE,
            WC_LISTVIEWW,
            PCWSTR::null(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(LVS_REPORT | LVS_SHOWSELALWAYS),
            16,
            188,
            1232,
            635,
            Some(hwnd),
            Some(HMENU(ID_LIST as usize as *mut c_void)),
            None,
            None,
        )?;
        SendMessageW(
            list,
            LVM_SETEXTENDEDLISTVIEWSTYLE,
            Some(WPARAM(0)),
            Some(LPARAM(
                (LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER | LVS_EX_CHECKBOXES) as isize,
            )),
        );
        add_list_column(list, 0, "状态", 110);
        add_list_column(list, 1, "相对路径", 590);
        add_list_column(list, 2, "大小（字节）", 130);
        add_list_column(list, 3, "修改时间", 185);
        add_list_column(list, 4, "备注", 220);
        let status = label("就绪", 16, 835, 1232)?;

        for control in [
            server_label,
            host,
            port_label,
            port,
            user_label,
            username,
            password_label,
            password,
            remote_root_label,
            remote_root,
            encoding_label,
            encoding,
            ignore_key,
            legacy_ssh,
            save_button,
            test_button,
            baseline_label,
            baseline,
            scan_button,
            cancel_button,
            delete_history_button,
            filter_label,
            filter,
            search_label,
            search,
            select_all_button,
            invert_selection_button,
            clear_selection_button,
            download_button,
            list,
            summary,
            status,
        ] {
            SendMessageW(
                control,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
        }
        let _ = EnableWindow(cancel_button, false);

        Ok(Self {
            hwnd,
            font,
            host,
            port,
            username,
            password,
            remote_root,
            encoding,
            ignore_key,
            legacy_ssh,
            save_button,
            test_button,
            baseline,
            scan_button,
            cancel_button,
            delete_history_button,
            filter,
            search,
            select_all_button,
            invert_selection_button,
            clear_selection_button,
            download_button,
            list,
            summary,
            status,
            config_path,
            data_dir,
            app_config,
            baseline_choices: Vec::new(),
            rows: Vec::new(),
            visible_rows: Vec::new(),
            result_config: None,
            cancel: None,
            busy: false,
        })
    }

    unsafe fn load_controls_from_config(&self) {
        let cfg = &self.app_config.connection;
        set_text(self.host, &cfg.host);
        set_text(self.port, &cfg.port.to_string());
        set_text(self.username, &cfg.username);
        set_text(self.password, &cfg.password);
        set_text(self.remote_root, &cfg.remote_root);
        SendMessageW(
            self.encoding,
            CB_SETCURSEL,
            Some(WPARAM(if cfg.encoding == RemoteEncoding::Utf8 {
                0
            } else {
                1
            })),
            None,
        );
        SendMessageW(
            self.ignore_key,
            BM_SETCHECK,
            Some(WPARAM(if cfg.ignore_host_key {
                BST_CHECKED.0 as usize
            } else {
                BST_UNCHECKED.0 as usize
            })),
            None,
        );
        SendMessageW(
            self.legacy_ssh,
            BM_SETCHECK,
            Some(WPARAM(if cfg.allow_legacy_ssh {
                BST_CHECKED.0 as usize
            } else {
                BST_UNCHECKED.0 as usize
            })),
            None,
        );
    }

    unsafe fn read_config_from_controls(&self) -> Result<ConnectionConfig> {
        let port_text = get_text(self.port);
        let cfg = ConnectionConfig {
            host: get_text(self.host).trim().to_owned(),
            port: port_text.trim().parse().context("端口格式不正确")?,
            username: get_text(self.username),
            password: get_text(self.password),
            remote_root: get_text(self.remote_root),
            encoding: if combo_selection(self.encoding) == 1 {
                RemoteEncoding::Gbk
            } else {
                RemoteEncoding::Utf8
            },
            ignore_host_key: SendMessageW(self.ignore_key, BM_GETCHECK, None, None).0 as u32
                == BST_CHECKED.0,
            allow_legacy_ssh: SendMessageW(self.legacy_ssh, BM_GETCHECK, None, None).0 as u32
                == BST_CHECKED.0,
        };
        cfg.validate()?;
        Ok(cfg)
    }

    unsafe fn save_config(&mut self) -> Result<ConnectionConfig> {
        let cfg = self.read_config_from_controls()?;
        self.app_config.connection = cfg.clone();
        config::save(&self.config_path, &self.app_config)?;
        self.refresh_history()?;
        Ok(cfg)
    }

    unsafe fn refresh_history(&mut self) -> Result<()> {
        let metas = snapshot::list_snapshots(&self.data_dir.join("snapshots"))?;
        let key = self
            .read_config_from_controls()
            .ok()
            .and_then(|cfg| cfg.compatibility_key().ok());
        self.baseline_choices.clear();
        SendMessageW(self.baseline, CB_RESETCONTENT, None, None);
        combo_add(self.baseline, "无基准（仅保存快照）");
        let mut default_index = 0usize;
        for meta in metas {
            let compatible = key
                .as_ref()
                .is_some_and(|value| value == &meta.compatibility_key);
            let state = if meta.completeness == SnapshotCompleteness::Complete {
                "完整"
            } else {
                "不完整"
            };
            let compatibility = if compatible { "" } else { " / 不兼容" };
            combo_add(
                self.baseline,
                &format!(
                    "{} / {}{}",
                    snapshot::display_time_local(meta.finished_at_utc),
                    state,
                    compatibility
                ),
            );
            self.baseline_choices.push(BaselineChoice {
                meta: meta.clone(),
                compatible,
            });
            if default_index == 0
                && compatible
                && meta.completeness == SnapshotCompleteness::Complete
            {
                default_index = self.baseline_choices.len();
            }
        }
        SendMessageW(
            self.baseline,
            CB_SETCURSEL,
            Some(WPARAM(default_index)),
            None,
        );
        Ok(())
    }

    unsafe fn selected_baseline(&self) -> Result<Option<SnapshotMeta>> {
        let selection = combo_selection(self.baseline);
        if selection <= 0 {
            return Ok(None);
        }
        let choice = self
            .baseline_choices
            .get(selection as usize - 1)
            .context("无效的基准记录")?;
        anyhow::ensure!(choice.compatible, "所选记录与当前服务器或远程目录不兼容");
        if choice.meta.completeness == SnapshotCompleteness::Incomplete {
            let answer = message_box(
                self.hwnd,
                "所选基准是不完整快照，比较结果可能不准确。仍要继续吗？",
                "不完整基准",
                MB_YESNO | MB_ICONWARNING,
            );
            if answer != IDYES {
                anyhow::bail!("已取消扫描");
            }
        }
        Ok(Some(choice.meta.clone()))
    }

    unsafe fn set_busy(&mut self, busy: bool, cancel: Option<CancellationToken>) {
        self.busy = busy;
        self.cancel = cancel;
        for control in [
            self.save_button,
            self.test_button,
            self.scan_button,
            self.download_button,
            self.delete_history_button,
            self.select_all_button,
            self.invert_selection_button,
            self.clear_selection_button,
        ] {
            let _ = EnableWindow(control, !busy);
        }
        let _ = EnableWindow(self.cancel_button, busy);
    }

    unsafe fn start_test(&mut self) -> Result<()> {
        if self.busy {
            return Ok(());
        }
        let cfg = self.save_config()?;
        let hwnd_value = self.hwnd.0 as isize;
        self.set_busy(true, Some(CancellationToken::new()));
        set_text(self.status, "正在测试连接……");
        std::thread::spawn(move || {
            let result = tokio::runtime::Runtime::new()
                .map_err(anyhow::Error::from)
                .and_then(|runtime| {
                    runtime.block_on(sftp::test_connection(&cfg, host_key_prompt(hwnd_value)))
                });
            post_worker(
                hwnd_value,
                WorkerMessage::Test(result.map_err(|error| format_error_chain(&error))),
            );
        });
        Ok(())
    }

    unsafe fn start_scan(&mut self) -> Result<()> {
        if self.busy {
            return Ok(());
        }
        let cfg = self.save_config()?;
        let baseline = self.selected_baseline()?;
        let baseline_id = baseline.as_ref().map(|value| value.scan_id.clone());
        let cancel = CancellationToken::new();
        let hwnd_value = self.hwnd.0 as isize;
        self.set_busy(true, Some(cancel.clone()));
        self.rows.clear();
        self.refresh_list();
        set_text(self.status, "正在连接并扫描……");
        std::thread::spawn(move || {
            let progress = progress_callback(hwnd_value);
            let result = tokio::runtime::Runtime::new()
                .map_err(anyhow::Error::from)
                .and_then(|runtime| {
                    runtime.block_on(sftp::scan(
                        &cfg,
                        baseline_id,
                        host_key_prompt(hwnd_value),
                        cancel,
                        progress,
                    ))
                })
                .map(Box::new)
                .map_err(|error| format_error_chain(&error));
            post_worker(
                hwnd_value,
                WorkerMessage::Scan {
                    config: cfg,
                    result,
                },
            );
        });
        Ok(())
    }

    unsafe fn finish_scan(&mut self, cfg: ConnectionConfig, mut snapshot: Snapshot) -> Result<()> {
        if snapshot.meta.completeness == SnapshotCompleteness::Incomplete {
            let detail = format!(
                "扫描遇到 {} 个错误。是否仍保存为不完整快照？",
                snapshot.errors.len()
            );
            if message_box(self.hwnd, &detail, "扫描不完整", MB_YESNO | MB_ICONWARNING) != IDYES
            {
                set_text(self.status, "已放弃不完整扫描结果");
                return Ok(());
            }
        }
        snapshot.meta.finished_at_utc = Utc::now();
        snapshot::write_snapshot(&self.data_dir.join("snapshots"), &snapshot)?;
        self.result_config = Some(cfg);

        if let Some(baseline_id) = &snapshot.meta.baseline_scan_id {
            let baseline_path =
                snapshot::snapshot_path(&self.data_dir.join("snapshots"), baseline_id);
            let baseline = snapshot::read_snapshot(&baseline_path)?;
            let report = diff::compare(&baseline, &snapshot);
            diff::write_report(&self.data_dir.join("reports"), &report)?;
            self.rows = report.entries.iter().map(row_from_diff).collect();
            set_text(
                self.summary,
                &format!(
                    "新增 {}　疑似新增 {}　删除 {}　修改 {}　未变化 {}　未知 {}　扫描错误 {}",
                    report.counts.added,
                    report.counts.possibly_added,
                    report.counts.deleted,
                    report.counts.modified,
                    report.counts.unchanged,
                    report.counts.unknown,
                    snapshot.errors.len()
                ),
            );
            if let Some(warning) = report.warning {
                message_box(self.hwnd, &warning, "比较警告", MB_OK | MB_ICONWARNING);
            }
        } else {
            self.rows = snapshot
                .files
                .iter()
                .map(|file| UiRow {
                    checked: false,
                    status: None,
                    status_label: "初始".into(),
                    path_display: file.relative_path_display.clone(),
                    path_raw: file.relative_path_raw.clone(),
                    size: file.size,
                    modified_unix: file.modified_unix,
                    downloadable: true,
                    note: if file.display_decode_error {
                        "文件名解码包含替代字符".into()
                    } else {
                        String::new()
                    },
                })
                .collect();
            set_text(
                self.summary,
                &format!(
                    "初始快照：文件 {}　扫描错误 {}　跳过链接 {}",
                    snapshot.files.len(),
                    snapshot.errors.len(),
                    snapshot.skipped_symlinks
                ),
            );
        }
        self.refresh_history()?;
        self.refresh_list();
        set_text(
            self.status,
            &format!("扫描完成，已保存快照 {}", snapshot.meta.scan_id),
        );
        Ok(())
    }

    unsafe fn start_download(&mut self) -> Result<()> {
        if self.busy {
            return Ok(());
        }
        self.sync_visible_checks();
        let requests = self
            .rows
            .iter()
            .filter(|row| row.checked && row.downloadable)
            .map(|row| DownloadRequest {
                relative_path_raw: row.path_raw.clone(),
                display_path: row.path_display.clone(),
            })
            .collect::<Vec<_>>();
        anyhow::ensure!(!requests.is_empty(), "请勾选至少一个当前仍存在的文件");
        let root = pick_folder(self.hwnd)?.context("未选择下载目录")?;
        self.app_config.last_download_root = Some(root.clone());
        config::save(&self.config_path, &self.app_config)?;
        let cfg = self
            .result_config
            .clone()
            .unwrap_or(self.read_config_from_controls()?);
        let cancel = CancellationToken::new();
        let hwnd_value = self.hwnd.0 as isize;
        self.set_busy(true, Some(cancel.clone()));
        set_text(self.status, "正在下载……");
        std::thread::spawn(move || {
            let result = tokio::runtime::Runtime::new()
                .map_err(anyhow::Error::from)
                .and_then(|runtime| {
                    runtime.block_on(sftp::download(
                        &cfg,
                        requests,
                        &root,
                        host_key_prompt(hwnd_value),
                        cancel,
                        progress_callback(hwnd_value),
                    ))
                })
                .map_err(|error| format_error_chain(&error));
            post_worker(hwnd_value, WorkerMessage::Download(result));
        });
        Ok(())
    }

    unsafe fn delete_selected_history(&mut self) -> Result<()> {
        let selection = combo_selection(self.baseline);
        anyhow::ensure!(selection > 0, "请选择要删除的扫描记录");
        let choice = self
            .baseline_choices
            .get(selection as usize - 1)
            .context("无效的历史记录")?;
        if message_box(
            self.hwnd,
            &format!("确定永久删除扫描记录 {} 吗？", choice.meta.scan_id),
            "删除历史记录",
            MB_YESNO | MB_ICONWARNING,
        ) != IDYES
        {
            return Ok(());
        }
        let scan_id = choice.meta.scan_id.clone();
        let path = snapshot::snapshot_path(&self.data_dir.join("snapshots"), &scan_id);
        if path.exists() {
            fs::remove_file(path)?;
        }
        let report_dir = self.data_dir.join("reports");
        if report_dir.exists() {
            for entry in fs::read_dir(report_dir)? {
                let path = entry?.path();
                if path
                    .file_name()
                    .and_then(|value| value.to_str())
                    .is_some_and(|name| name.contains(&scan_id))
                {
                    fs::remove_file(path).ok();
                }
            }
        }
        self.refresh_history()?;
        set_text(self.status, "历史记录已删除");
        Ok(())
    }

    unsafe fn refresh_list(&mut self) {
        self.sync_visible_checks();
        SendMessageW(self.list, LVM_DELETEALLITEMS, None, None);
        self.visible_rows.clear();
        let filter = combo_selection(self.filter);
        let search = get_text(self.search).trim().to_lowercase();
        let search = if search == "搜索路径" {
            String::new()
        } else {
            search
        };
        for (index, row) in self.rows.iter().enumerate() {
            let filter_match = match filter {
                0 => row.status.map(DiffStatus::is_change).unwrap_or(true),
                1 => true,
                2 => matches!(
                    row.status,
                    Some(DiffStatus::Added | DiffStatus::PossiblyAdded)
                ),
                3 => row.status == Some(DiffStatus::Deleted),
                4 => row.status == Some(DiffStatus::Modified),
                5 => row.status == Some(DiffStatus::Unknown),
                _ => true,
            };
            if !filter_match
                || (!search.is_empty() && !row.path_display.to_lowercase().contains(&search))
            {
                continue;
            }
            let visible = self.visible_rows.len() as i32;
            insert_list_item(self.list, visible, 0, &row.status_label);
            set_list_item(self.list, visible, 1, &row.path_display);
            set_list_item(
                self.list,
                visible,
                2,
                &row.size.map(|v| v.to_string()).unwrap_or_default(),
            );
            set_list_item(self.list, visible, 3, &format_unix(row.modified_unix));
            set_list_item(self.list, visible, 4, &row.note);
            self.visible_rows.push(index);
            set_list_item_checked(self.list, visible, row.checked && row.downloadable);
        }
    }

    unsafe fn sync_visible_checks(&mut self) {
        for (visible_index, row_index) in self.visible_rows.iter().copied().enumerate() {
            if let Some(row) = self.rows.get_mut(row_index) {
                row.checked =
                    row.downloadable && list_item_checked(self.list, visible_index as i32);
            }
        }
    }

    unsafe fn set_visible_checks(&mut self, action: SelectionAction) {
        self.sync_visible_checks();
        if matches!(action, SelectionAction::Clear) {
            for row in &mut self.rows {
                row.checked = false;
            }
            for visible_index in 0..self.visible_rows.len() {
                set_list_item_checked(self.list, visible_index as i32, false);
            }
            set_text(self.status, "已清空全部勾选");
            return;
        }
        for (visible_index, row_index) in self.visible_rows.iter().copied().enumerate() {
            let Some(row) = self.rows.get_mut(row_index) else {
                continue;
            };
            row.checked = row.downloadable
                && match action {
                    SelectionAction::SelectAll => true,
                    SelectionAction::Invert => !row.checked,
                    SelectionAction::Clear => unreachable!(),
                };
            set_list_item_checked(self.list, visible_index as i32, row.checked);
        }
        set_text(
            self.status,
            match action {
                SelectionAction::SelectAll => "已全选当前结果中的可下载文件",
                SelectionAction::Invert => "已反选当前结果中的可下载文件",
                SelectionAction::Clear => unreachable!(),
            },
        );
    }

    unsafe fn resize(&self) {
        let mut rect = RECT::default();
        if GetClientRect(self.hwnd, &mut rect).is_err() {
            return;
        }
        let width = (rect.right - rect.left).max(700);
        let height = (rect.bottom - rect.top).max(500);
        SetWindowPos(
            self.list,
            None,
            16,
            188,
            width - 32,
            height - 226,
            SWP_NOZORDER,
        )
        .ok();
        SetWindowPos(
            self.status,
            None,
            16,
            height - 26,
            width - 32,
            26,
            SWP_NOZORDER,
        )
        .ok();
    }

    unsafe fn report_error(&self, operation: &str, details: &str) {
        set_text(self.status, &format!("{operation}失败"));
        let endpoint = format!(
            "{}:{}",
            self.app_config.connection.host.trim(),
            self.app_config.connection.port
        );
        let log_note = match append_error_log(&self.data_dir, operation, &endpoint, details) {
            Ok(path) => format!("详细日志：{}", path.display()),
            Err(error) => format!("写入错误日志失败：{error:#}"),
        };
        let message = format!(
            "{operation}失败。\n\n服务器：{endpoint}\n\n错误详情：\n{details}\n\n排查建议：\n{}\n\n{log_note}\n\n提示：按 Ctrl+C 可以复制本窗口的全部内容。",
            diagnostic_hint(details)
        );
        message_box(
            self.hwnd,
            &message,
            &format!("{operation}失败"),
            MB_OK | MB_ICONERROR,
        );
    }
}

impl Drop for AppState {
    fn drop(&mut self) {
        unsafe {
            if !self.font.0.is_null() {
                let _ = DeleteObject(HGDIOBJ(self.font.0));
            }
        }
    }
}

fn row_from_diff(entry: &DiffEntry) -> UiRow {
    UiRow {
        checked: false,
        status: Some(entry.status),
        status_label: entry.status.label().into(),
        path_display: entry.path_display.clone(),
        path_raw: entry.path_raw.clone(),
        size: entry.current_size.or(entry.baseline_size),
        modified_unix: entry.current_modified_unix.or(entry.baseline_modified_unix),
        downloadable: entry.downloadable,
        note: entry.note.clone(),
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCCREATE {
        let _ = lparam.0 as *const CREATESTRUCTW;
    }
    let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AppState;
    if pointer.is_null() {
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
    let state = &mut *pointer;
    match message {
        WM_COMMAND => {
            let id = loword(wparam.0) as i32;
            let notification = hiword(wparam.0) as u32;
            let result = match (id, notification) {
                (ID_SAVE, n) if n == BN_CLICKED => state.save_config().map(|_| {
                    set_text(state.status, "配置已保存（密码为明文）");
                }),
                (ID_TEST, n) if n == BN_CLICKED => state.start_test(),
                (ID_SCAN, n) if n == BN_CLICKED => state.start_scan(),
                (ID_CANCEL, n) if n == BN_CLICKED => {
                    if let Some(cancel) = &state.cancel {
                        cancel.cancel();
                    }
                    set_text(state.status, "正在取消……");
                    Ok(())
                }
                (ID_DOWNLOAD, n) if n == BN_CLICKED => state.start_download(),
                (ID_SELECT_ALL, n) if n == BN_CLICKED => {
                    state.set_visible_checks(SelectionAction::SelectAll);
                    Ok(())
                }
                (ID_INVERT_SELECTION, n) if n == BN_CLICKED => {
                    state.set_visible_checks(SelectionAction::Invert);
                    Ok(())
                }
                (ID_CLEAR_SELECTION, n) if n == BN_CLICKED => {
                    state.set_visible_checks(SelectionAction::Clear);
                    Ok(())
                }
                (ID_DELETE_HISTORY, n) if n == BN_CLICKED => state.delete_selected_history(),
                (ID_LEGACY_SSH, n) if n == BN_CLICKED => {
                    if SendMessageW(state.legacy_ssh, BM_GETCHECK, None, None).0 as u32
                        == BST_CHECKED.0
                    {
                        message_box(
                            hwnd,
                            "此模式会允许 SHA-1 密钥交换、SHA-1 MAC 和 AES-CBC，仅应对无法升级的旧服务器启用。\n\n请确认服务器地址和主机密钥指纹可信。",
                            "旧SSH兼容模式警告",
                            MB_OK | MB_ICONWARNING,
                        );
                    }
                    Ok(())
                }
                (ID_FILTER, _) => {
                    state.refresh_list();
                    Ok(())
                }
                (ID_SEARCH, n) if n == EN_CHANGE => {
                    state.refresh_list();
                    Ok(())
                }
                (ID_CONTEXT_DOWNLOAD_I32, _) => state.start_download(),
                _ => Ok(()),
            };
            if let Err(error) = result {
                state.report_error("操作", &format_error_chain(&error));
            }
            LRESULT(0)
        }
        WM_CONTEXTMENU => {
            if HWND(wparam.0 as *mut c_void) == state.list {
                let menu = CreatePopupMenu().unwrap_or_default();
                AppendMenuW(menu, MF_STRING, ID_CONTEXT_DOWNLOAD, w!("下载勾选文件")).ok();
                let x = loword(lparam.0 as usize) as i16 as i32;
                let y = hiword(lparam.0 as usize) as i16 as i32;
                let command = TrackPopupMenu(
                    menu,
                    TPM_LEFTALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD,
                    x,
                    y,
                    None,
                    hwnd,
                    None,
                );
                DestroyMenu(menu).ok();
                if command.0 == ID_CONTEXT_DOWNLOAD as i32
                    && let Err(error) = state.start_download()
                {
                    state.report_error("下载", &format_error_chain(&error));
                }
            }
            LRESULT(0)
        }
        WM_APP_PROGRESS => {
            let text = Box::from_raw(lparam.0 as *mut String);
            set_text(state.status, &text);
            LRESULT(0)
        }
        WM_APP_COMPLETE => {
            let worker = *Box::from_raw(lparam.0 as *mut WorkerMessage);
            state.set_busy(false, None);
            let (operation, result) = match worker {
                WorkerMessage::Test(result) => {
                    let result = result
                        .map(|_| {
                            set_text(state.status, "连接测试成功");
                            message_box(
                                hwnd,
                                "SFTP连接和目录访问正常。",
                                "测试成功",
                                MB_OK | MB_ICONINFORMATION,
                            );
                        })
                        .map_err(anyhow::Error::msg);
                    ("连接测试", result)
                }
                WorkerMessage::Scan { config, result } => {
                    let result = result
                        .map_err(anyhow::Error::msg)
                        .and_then(|snapshot| state.finish_scan(config, *snapshot));
                    ("扫描", result)
                }
                WorkerMessage::Download(result) => {
                    let result = result
                        .map(|value| {
                            set_text(
                                state.status,
                                &format!(
                                    "下载完成：成功 {}，失败 {}，目录 {}",
                                    value.succeeded,
                                    value.failures.len(),
                                    value.destination.display()
                                ),
                            );
                            let detail = if value.failures.is_empty() {
                                format!(
                                    "已下载 {} 个文件到：\n{}",
                                    value.succeeded,
                                    value.destination.display()
                                )
                            } else {
                                let failures = value
                                    .failures
                                    .iter()
                                    .take(10)
                                    .map(|item| format!("{}：{}", item.display_path, item.message))
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                format!(
                                    "成功 {}，失败 {}。\n目录：{}\n\n{}",
                                    value.succeeded,
                                    value.failures.len(),
                                    value.destination.display(),
                                    failures
                                )
                            };
                            message_box(
                                hwnd,
                                &detail,
                                "下载结果",
                                MB_OK
                                    | if value.failures.is_empty() {
                                        MB_ICONINFORMATION
                                    } else {
                                        MB_ICONWARNING
                                    },
                            );
                        })
                        .map_err(anyhow::Error::msg);
                    ("下载", result)
                }
            };
            if let Err(error) = result {
                state.report_error(operation, &format_error_chain(&error));
            }
            LRESULT(0)
        }
        WM_SIZE => {
            state.resize();
            LRESULT(0)
        }
        WM_CLOSE => {
            if state.busy
                && message_box(
                    hwnd,
                    "当前操作尚未结束，确定退出吗？",
                    "确认退出",
                    MB_YESNO | MB_ICONQUESTION,
                ) != IDYES
            {
                return LRESULT(0);
            }
            if let Some(cancel) = &state.cancel {
                cancel.cancel();
            }
            windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd).ok();
            LRESULT(0)
        }
        WM_DESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(pointer));
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn create_control(
    parent: HWND,
    class: PCWSTR,
    text: &str,
    style: windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE,
    ex_style: WINDOW_EX_STYLE,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    id: i32,
) -> Result<HWND> {
    let text = wide(text);
    CreateWindowExW(
        ex_style,
        class,
        PCWSTR(text.as_ptr()),
        style,
        x,
        y,
        width,
        height,
        Some(parent),
        if id == 0 {
            None
        } else {
            Some(HMENU(id as usize as *mut c_void))
        },
        None,
        None,
    )
    .map_err(Into::into)
}

unsafe fn add_list_column(list: HWND, index: i32, text: &str, width: i32) {
    let mut text = wide(text);
    let mut column = LVCOLUMNW {
        mask: LVCF_TEXT | LVCF_WIDTH,
        cx: width,
        pszText: PWSTR(text.as_mut_ptr()),
        ..Default::default()
    };
    SendMessageW(
        list,
        LVM_INSERTCOLUMNW,
        Some(WPARAM(index as usize)),
        Some(LPARAM(&mut column as *mut _ as isize)),
    );
}

unsafe fn insert_list_item(list: HWND, row: i32, column: i32, text: &str) {
    let mut text = wide(text);
    let mut item = LVITEMW {
        mask: LVIF_TEXT,
        iItem: row,
        iSubItem: column,
        pszText: PWSTR(text.as_mut_ptr()),
        ..Default::default()
    };
    SendMessageW(
        list,
        LVM_INSERTITEMW,
        None,
        Some(LPARAM(&mut item as *mut _ as isize)),
    );
}

unsafe fn set_list_item(list: HWND, row: i32, column: i32, text: &str) {
    let mut text = wide(text);
    let mut item = LVITEMW {
        mask: LVIF_TEXT,
        iItem: row,
        iSubItem: column,
        pszText: PWSTR(text.as_mut_ptr()),
        ..Default::default()
    };
    SendMessageW(
        list,
        LVM_SETITEMW,
        None,
        Some(LPARAM(&mut item as *mut _ as isize)),
    );
}

unsafe fn list_item_checked(list: HWND, row: i32) -> bool {
    let state = SendMessageW(
        list,
        LVM_GETITEMSTATE,
        Some(WPARAM(row as usize)),
        Some(LPARAM(LVIS_STATEIMAGEMASK.0 as isize)),
    )
    .0 as u32;
    state & LVIS_STATEIMAGEMASK.0 == 2 << 12
}

unsafe fn set_list_item_checked(list: HWND, row: i32, checked: bool) {
    let mut item = LVITEMW {
        state: LIST_VIEW_ITEM_STATE_FLAGS((if checked { 2 } else { 1 }) << 12),
        stateMask: LVIS_STATEIMAGEMASK,
        ..Default::default()
    };
    SendMessageW(
        list,
        LVM_SETITEMSTATE,
        Some(WPARAM(row as usize)),
        Some(LPARAM(&mut item as *mut _ as isize)),
    );
}

unsafe fn combo_add(combo: HWND, text: &str) {
    let value = wide(text);
    SendMessageW(
        combo,
        CB_ADDSTRING,
        None,
        Some(LPARAM(value.as_ptr() as isize)),
    );
}

unsafe fn combo_selection(combo: HWND) -> i32 {
    SendMessageW(combo, CB_GETCURSEL, None, None).0 as i32
}

unsafe fn get_text(hwnd: HWND) -> String {
    let length = GetWindowTextLengthW(hwnd);
    let mut buffer = vec![0u16; length as usize + 1];
    let count = GetWindowTextW(hwnd, &mut buffer);
    String::from_utf16_lossy(&buffer[..count as usize])
}

unsafe fn set_text(hwnd: HWND, text: &str) {
    let value = wide(text);
    SetWindowTextW(hwnd, PCWSTR(value.as_ptr())).ok();
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn loword(value: usize) -> u16 {
    value as u16
}
fn hiword(value: usize) -> u16 {
    (value >> 16) as u16
}

unsafe fn message_box(
    hwnd: HWND,
    text: &str,
    title: &str,
    style: windows::Win32::UI::WindowsAndMessaging::MESSAGEBOX_STYLE,
) -> windows::Win32::UI::WindowsAndMessaging::MESSAGEBOX_RESULT {
    let text = wide(text);
    let title = wide(title);
    MessageBoxW(
        Some(hwnd),
        PCWSTR(text.as_ptr()),
        PCWSTR(title.as_ptr()),
        style,
    )
}

fn format_error_chain(error: &anyhow::Error) -> String {
    error
        .chain()
        .enumerate()
        .map(|(index, cause)| {
            if index == 0 {
                cause.to_string()
            } else {
                format!("原因 {index}：{cause}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn diagnostic_hint(details: &str) -> &'static str {
    let lower = details.to_lowercase();
    if lower.contains("no common kex") || lower.contains("key exchange method") {
        "服务器只支持旧密钥交换算法时，可勾选“兼容旧SSH弱算法”；该模式存在安全风险，应优先升级服务器。"
    } else if lower.contains("no common cipher") || lower.contains("no common mac") {
        "服务器只支持旧加密或校验算法时，可勾选“兼容旧SSH弱算法”；该模式存在安全风险。"
    } else if lower.contains("timed out") || details.contains("超时") {
        "检查服务器是否在线、防火墙是否放行该端口，以及公网/内网地址是否可达。"
    } else if lower.contains("connection refused") || details.contains("连接被拒绝") {
        "目标主机可达，但该端口没有SSH服务监听；检查端口号和服务器SSH服务。"
    } else if lower.contains("dns")
        || lower.contains("name or service not known")
        || lower.contains("no such host")
        || details.contains("找不到主机")
    {
        "检查服务器域名拼写和DNS；也可以临时改用服务器IP测试。"
    } else if lower.contains("auth")
        || lower.contains("password")
        || details.contains("认证")
        || details.contains("用户名或密码")
    {
        "检查用户名和密码，并确认服务器允许密码认证；只允许密钥登录的服务器暂不支持。"
    } else if lower.contains("subsystem") || details.contains("SFTP子系统") {
        "服务器接受了SSH连接，但没有启用SFTP子系统；请检查sshd_config中的Subsystem配置。"
    } else if details.contains("远程目录") || lower.contains("no such file") {
        "连接和认证可能已成功；检查远程目录是否存在、账号是否有权限，以及路径编码是否正确。"
    } else {
        "核对服务器地址、端口、用户名、密码和远程目录；日志中的最末层原因通常最关键。"
    }
}

fn append_error_log(
    data_dir: &Path,
    operation: &str,
    endpoint: &str,
    details: &str,
) -> Result<PathBuf> {
    let log_dir = data_dir.join("logs");
    fs::create_dir_all(&log_dir)
        .with_context(|| format!("无法创建日志目录：{}", log_dir.display()))?;
    let log_path = log_dir.join("application.log");
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .with_context(|| format!("无法打开日志文件：{}", log_path.display()))?;
    writeln!(
        file,
        "[{}] {}失败，服务器 {}\n{}\n",
        Local::now().format("%Y-%m-%d %H:%M:%S"),
        operation,
        endpoint,
        details
    )
    .with_context(|| format!("无法写入日志文件：{}", log_path.display()))?;
    Ok(log_path)
}

fn host_key_prompt(hwnd_value: isize) -> sftp::HostKeyPrompt {
    Arc::new(move |info: HostKeyInfo| unsafe {
        let hwnd = HWND(hwnd_value as *mut c_void);
        let text = format!(
            "服务器发送了以下SSH主机密钥：\n\n算法：{}\n指纹：{}\n\n是否仅本次接受该密钥？",
            info.algorithm, info.fingerprint_sha256
        );
        message_box(
            hwnd,
            &text,
            "确认服务器主机密钥",
            MB_YESNO | MB_ICONQUESTION,
        ) == IDYES
    })
}

fn progress_callback(hwnd_value: isize) -> sftp::ProgressCallback {
    Arc::new(move |progress| {
        let text = match progress {
            TransferProgress::Scanning {
                directories,
                files,
                current_path,
            } => format!("正在扫描：目录 {directories}，文件 {files}　{current_path}"),
            TransferProgress::Downloading {
                index,
                total,
                current_path,
                bytes,
            } => format!("正在下载 {index}/{total}：{current_path}（{bytes} 字节）"),
        };
        post_box(hwnd_value, WM_APP_PROGRESS, Box::new(text));
    })
}

fn post_worker(hwnd_value: isize, message: WorkerMessage) {
    post_box(hwnd_value, WM_APP_COMPLETE, Box::new(message));
}

fn post_box<T>(hwnd_value: isize, message: u32, value: Box<T>) {
    let pointer = Box::into_raw(value);
    let result = unsafe {
        PostMessageW(
            Some(HWND(hwnd_value as *mut c_void)),
            message,
            WPARAM(0),
            LPARAM(pointer as isize),
        )
    };
    if result.is_err() {
        unsafe {
            drop(Box::from_raw(pointer));
        }
    }
}

unsafe fn pick_folder(hwnd: HWND) -> Result<Option<PathBuf>> {
    let dialog: IFileOpenDialog = CoCreateInstance(
        &FileOpenDialog,
        None::<&windows::core::IUnknown>,
        CLSCTX_INPROC_SERVER,
    )?;
    let base: IFileDialog = dialog.cast()?;
    base.SetOptions(FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
    base.SetTitle(w!("选择下载根目录"))?;
    if base.Show(Some(hwnd)).is_err() {
        return Ok(None);
    }
    let item = base.GetResult()?;
    let path = item.GetDisplayName(SIGDN_FILESYSPATH)?;
    let text = path.to_string()?;
    CoTaskMemFree(Some(path.0 as *const c_void));
    Ok(Some(PathBuf::from(text)))
}

fn format_unix(value: Option<u32>) -> String {
    value
        .and_then(|seconds| DateTime::<Utc>::from_timestamp(seconds as i64, 0))
        .map(|time| {
            time.with_timezone(&Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_default()
}
