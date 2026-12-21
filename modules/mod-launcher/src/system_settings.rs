use crate::scanner::build_pinyin_keys;

/// 系统设置面板直达索引项（预计算标题与同义关键词拼音，支持无前缀与 `sys ` 前缀融合搜索）。
#[derive(Debug, Clone)]
pub struct SystemSettingEntry {
    pub id: String,
    pub title: String,
    pub category: String,
    pub keywords: String,
    pub uri: String,
    pub full_pinyin: String,
    pub abbr_pinyin: String,
    pub keywords_full_pinyin: String,
    pub keywords_abbr_pinyin: String,
}

impl SystemSettingEntry {
    pub fn new(
        slug: &str,
        title: &str,
        category: &str,
        keywords: &str,
        uri: &str,
    ) -> Self {
        let (full_pinyin, abbr_pinyin) = build_pinyin_keys(title);
        let (keywords_full_pinyin, keywords_abbr_pinyin) = build_pinyin_keys(keywords);
        Self {
            id: format!("sys:{slug}"),
            title: title.to_string(),
            category: category.to_string(),
            keywords: keywords.to_string(),
            uri: uri.to_string(),
            full_pinyin,
            abbr_pinyin,
            keywords_full_pinyin,
            keywords_abbr_pinyin,
        }
    }
}

/// 返回当前操作系统内置的高频系统设置深度链接目录。
pub fn builtin_system_settings() -> Vec<SystemSettingEntry> {
    #[cfg(target_os = "macos")]
    {
        vec![
            SystemSettingEntry::new(
                "default-browser",
                "默认浏览器设置",
                "桌面与程序坞",
                "默认网页浏览器 浏览器 默认应用 default browser web browser dock",
                "x-apple.systempreferences:com.apple.Desktop-Settings.extension",
            ),
            SystemSettingEntry::new(
                "desktop-dock",
                "桌面与程序坞",
                "系统设置",
                "程序坞 调度中心 台前调度 dock stage manager hot corners",
                "x-apple.systempreferences:com.apple.Desktop-Settings.extension",
            ),
            SystemSettingEntry::new(
                "wifi",
                "Wi-Fi 与无线网络",
                "网络",
                "wifi 无线网 热点 wlan wireless network",
                "x-apple.systempreferences:com.apple.wifi-settings-extension",
            ),
            SystemSettingEntry::new(
                "bluetooth",
                "蓝牙设备",
                "系统设置",
                "蓝牙 耳机 键盘 鼠标 配对 bluetooth airpods",
                "x-apple.systempreferences:com.apple.BluetoothSettings",
            ),
            SystemSettingEntry::new(
                "network-proxy",
                "网络与代理",
                "网络",
                "网络 代理 proxy dns ip 以太网 ethernet",
                "x-apple.systempreferences:com.apple.Network-Settings.extension",
            ),
            SystemSettingEntry::new(
                "vpn",
                "VPN 设置",
                "网络",
                "vpn 虚拟专用网 代理 隧道",
                "x-apple.systempreferences:com.apple.NetworkExtensionSettingsUI.NESettingsUIExtension",
            ),
            SystemSettingEntry::new(
                "displays",
                "显示器与分辨率",
                "系统设置",
                "显示器 屏幕 分辨率 缩放 刷新率 亮度 夜览 displays monitor resolution",
                "x-apple.systempreferences:com.apple.Displays-Settings.extension",
            ),
            SystemSettingEntry::new(
                "sound",
                "声音与音频",
                "系统设置",
                "声音 音量 扬声器 麦克风 输出 输入 sound audio speaker",
                "x-apple.systempreferences:com.apple.Sound-Settings.extension",
            ),
            SystemSettingEntry::new(
                "keyboard",
                "键盘与快捷键",
                "系统设置",
                "键盘 快捷键 修饰键 按键重复 keyboard shortcuts",
                "x-apple.systempreferences:com.apple.Keyboard-Settings.extension",
            ),
            SystemSettingEntry::new(
                "input-method",
                "输入法与文字输入",
                "键盘",
                "输入法 拼音 键盘切换 文本替换 input source ime",
                "x-apple.systempreferences:com.apple.Keyboard-Settings.extension",
            ),
            SystemSettingEntry::new(
                "trackpad",
                "触控板设置",
                "系统设置",
                "触控板 手势 轻点 滚动方向 trackpad gesture",
                "x-apple.systempreferences:com.apple.Trackpad-Settings.extension",
            ),
            SystemSettingEntry::new(
                "mouse",
                "鼠标设置",
                "系统设置",
                "鼠标 指针速度 滚动 mouse cursor",
                "x-apple.systempreferences:com.apple.Mouse-Settings.extension",
            ),
            SystemSettingEntry::new(
                "appearance",
                "外观与深色模式",
                "系统设置",
                "外观 深色模式 浅色模式 暗黑模式 主题色 appearance dark mode theme",
                "x-apple.systempreferences:com.apple.Appearance-Settings.extension",
            ),
            SystemSettingEntry::new(
                "wallpaper",
                "壁纸设置",
                "系统设置",
                "壁纸 桌面背景 wallpaper background",
                "x-apple.systempreferences:com.apple.Wallpaper-Settings.extension",
            ),
            SystemSettingEntry::new(
                "notifications",
                "通知设置",
                "系统设置",
                "通知 消息提醒 横幅 notifications alert",
                "x-apple.systempreferences:com.apple.Notifications-Settings.extension",
            ),
            SystemSettingEntry::new(
                "focus",
                "专注模式与勿扰",
                "系统设置",
                "专注模式 勿扰模式 focus dnd do not disturb",
                "x-apple.systempreferences:com.apple.Focus-Settings.extension",
            ),
            SystemSettingEntry::new(
                "control-center",
                "控制中心与菜单栏",
                "系统设置",
                "控制中心 菜单栏 顶栏图标 control center menu bar",
                "x-apple.systempreferences:com.apple.ControlCenter-Settings.extension",
            ),
            SystemSettingEntry::new(
                "spotlight",
                "聚焦搜索 (Spotlight)",
                "系统设置",
                "聚焦 搜索 spotlight 索引",
                "x-apple.systempreferences:com.apple.Spotlight-Settings.extension",
            ),
            SystemSettingEntry::new(
                "privacy-security",
                "隐私与安全性",
                "系统设置",
                "隐私 安全 权限 门禁 文件保险箱 privacy security",
                "x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension",
            ),
            SystemSettingEntry::new(
                "privacy-accessibility",
                "辅助功能权限",
                "隐私与安全性",
                "辅助功能 权限 键鼠控制 accessibility permission",
                "x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?Privacy_Accessibility",
            ),
            SystemSettingEntry::new(
                "privacy-screen-capture",
                "录屏与系统录音权限",
                "隐私与安全性",
                "录屏 屏幕录制 截图权限 权限 screen recording capture permission",
                "x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?Privacy_ScreenCapture",
            ),
            SystemSettingEntry::new(
                "privacy-camera",
                "相机权限",
                "隐私与安全性",
                "相机 摄像头 权限 camera permission",
                "x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?Privacy_Camera",
            ),
            SystemSettingEntry::new(
                "privacy-microphone",
                "麦克风权限",
                "隐私与安全性",
                "麦克风 录音 权限 microphone permission",
                "x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?Privacy_Microphone",
            ),
            SystemSettingEntry::new(
                "privacy-full-disk",
                "完全磁盘访问权限",
                "隐私与安全性",
                "完全磁盘访问 磁盘权限 full disk access permission",
                "x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?Privacy_AllFiles",
            ),
            SystemSettingEntry::new(
                "general",
                "通用设置",
                "系统设置",
                "通用 general",
                "x-apple.systempreferences:com.apple.systempreferences.GeneralSettings",
            ),
            SystemSettingEntry::new(
                "about",
                "关于本机",
                "通用",
                "关于本机 序列号 内存 芯片 系统版本 about mac",
                "x-apple.systempreferences:com.apple.SystemProfiler.AboutExtension",
            ),
            SystemSettingEntry::new(
                "software-update",
                "软件更新",
                "通用",
                "软件更新 系统升级 update upgrade",
                "x-apple.systempreferences:com.apple.Software-Update-Settings.extension",
            ),
            SystemSettingEntry::new(
                "storage",
                "存储空间管理",
                "通用",
                "存储空间 磁盘空间 硬盘 清理 storage disk",
                "x-apple.systempreferences:com.apple.settings.Storage",
            ),
            SystemSettingEntry::new(
                "login-items",
                "登录项与开机自启",
                "通用",
                "登录项 开机自启 自启动 后台项 login items startup autostart",
                "x-apple.systempreferences:com.apple.LoginItems-Settings.extension",
            ),
            SystemSettingEntry::new(
                "airdrop-handoff",
                "隔空投送与接力",
                "通用",
                "隔空投送 接力 通用剪贴板 airdrop handoff",
                "x-apple.systempreferences:com.apple.AirDrop-Handoff-Settings.extension",
            ),
            SystemSettingEntry::new(
                "date-time",
                "日期与时间",
                "通用",
                "日期 时间 时区 24小时制 date time timezone",
                "x-apple.systempreferences:com.apple.Date-Time-Settings.extension",
            ),
            SystemSettingEntry::new(
                "language-region",
                "语言与地区",
                "通用",
                "语言 地区 中文 英文 language region locale",
                "x-apple.systempreferences:com.apple.Localization-Settings.extension",
            ),
            SystemSettingEntry::new(
                "sharing",
                "共享设置",
                "通用",
                "共享 文件共享 屏幕共享 远程登录 ssh sharing",
                "x-apple.systempreferences:com.apple.Sharing-Settings.extension",
            ),
            SystemSettingEntry::new(
                "time-machine",
                "时间机器备份",
                "通用",
                "时间机器 备份 time machine backup",
                "x-apple.systempreferences:com.apple.Time-Machine-Settings.extension",
            ),
            SystemSettingEntry::new(
                "battery",
                "电池与电源",
                "系统设置",
                "电池 电源 低电量 续航 能耗 battery power energy",
                "x-apple.systempreferences:com.apple.Battery-Settings.extension",
            ),
            SystemSettingEntry::new(
                "lock-screen",
                "锁屏与屏幕保护",
                "系统设置",
                "锁屏 屏保 休眠 自动锁定 lock screen screensaver",
                "x-apple.systempreferences:com.apple.Lock-Screen-Settings.extension",
            ),
            SystemSettingEntry::new(
                "touch-id",
                "触控 ID 与密码",
                "系统设置",
                "触控id 指纹 登录密码 touch id password",
                "x-apple.systempreferences:com.apple.Touch-ID-Settings.extension",
            ),
            SystemSettingEntry::new(
                "users-groups",
                "用户与群组",
                "系统设置",
                "用户 账户 管理员 群组 users groups account",
                "x-apple.systempreferences:com.apple.Users-Groups-Settings.extension",
            ),
            SystemSettingEntry::new(
                "printers",
                "打印机与扫描仪",
                "系统设置",
                "打印机 扫描仪 printer scanner",
                "x-apple.systempreferences:com.apple.Print-Scan-Settings.extension",
            ),
            SystemSettingEntry::new(
                "accessibility",
                "辅助功能（系统无障碍）",
                "系统设置",
                "无障碍 缩放 旁白 指针大小 减少动态效果 accessibility voiceover",
                "x-apple.systempreferences:com.apple.Accessibility-Settings.extension",
            ),
            SystemSettingEntry::new(
                "apple-account",
                "Apple 账户",
                "系统设置",
                "apple id 账户 icloud 云盘 同步 apple account",
                "x-apple.systempreferences:com.apple.systempreferences.AppleIDSettings",
            ),
        ]
    }

    #[cfg(target_os = "windows")]
    {
        vec![
            SystemSettingEntry::new(
                "default-browser",
                "默认浏览器设置",
                "应用",
                "默认应用 默认浏览器 default apps browser",
                "ms-settings:defaultapps",
            ),
            SystemSettingEntry::new(
                "wifi",
                "Wi-Fi 与无线网络",
                "网络",
                "wifi 无线网 wlan network",
                "ms-settings:network-wifi",
            ),
            SystemSettingEntry::new(
                "bluetooth",
                "蓝牙设备",
                "蓝牙和其他设备",
                "蓝牙 耳机 鼠标 键盘 bluetooth",
                "ms-settings:bluetooth",
            ),
            SystemSettingEntry::new(
                "network-proxy",
                "网络与代理",
                "网络",
                "代理 proxy network",
                "ms-settings:network-proxy",
            ),
            SystemSettingEntry::new(
                "displays",
                "显示器与分辨率",
                "系统",
                "显示器 缩放 分辨率 display",
                "ms-settings:display",
            ),
            SystemSettingEntry::new(
                "sound",
                "声音与音频",
                "系统",
                "声音 音量 扬声器 麦克风 sound audio",
                "ms-settings:sound",
            ),
            SystemSettingEntry::new(
                "startup",
                "开机自启应用",
                "应用",
                "启动项 开机自启 startup autostart",
                "ms-settings:startupapps",
            ),
            SystemSettingEntry::new(
                "appearance",
                "颜色与深色模式",
                "个性化",
                "外观 深色模式 浅色模式 主题 dark mode colors",
                "ms-settings:personalization-colors",
            ),
            SystemSettingEntry::new(
                "storage",
                "存储空间管理",
                "系统",
                "存储 磁盘 清理 storage disk",
                "ms-settings:storagesense",
            ),
            SystemSettingEntry::new(
                "windows-update",
                "Windows 更新",
                "系统",
                "系统更新 软件更新 update",
                "ms-settings:windowsupdate",
            ),
            SystemSettingEntry::new(
                "privacy-microphone",
                "麦克风权限",
                "隐私与安全性",
                "麦克风 权限 microphone privacy",
                "ms-settings:privacy-microphone",
            ),
            SystemSettingEntry::new(
                "apps-features",
                "已安装的应用",
                "应用",
                "卸载 程序 应用管理 apps features",
                "ms-settings:appsfeatures",
            ),
        ]
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Vec::new()
    }
}
