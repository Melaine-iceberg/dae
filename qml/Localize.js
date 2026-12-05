.pragma library

// Maps the fixed English strings the Rust models emit to the current UI
// language. The backend stays language-neutral so the same status feeds an
// English or a Chinese shell; only this table decides what the user reads.
//
// Anything not recognised is returned unchanged: a file name, a path or an
// unexpected error is more useful in its own words than hidden behind a
// generic replacement.

/// Translate a status line or a user-facing message.
function message(value) {
    if (!value)
        return value
    // A few model strings are several lines already — a conflict card's
    // `kind · size` / `Modified …` pair, or a media block. Each line is its
    // own sentence, so it is translated on its own.
    if (value.indexOf("\n") >= 0)
        return value.split("\n").map(line).join("\n")
    return line(value)
}

/// One line of a message, or the whole of a single-line one.
function line(value) {
    if (!value)
        return value

    const held = /^(.+) \(held by: (.+)\)$/.exec(value)
    if (held)
        return line(held[1]) + qsTr("（占用：%1）").arg(held[2])

    let match = /^Items: (\d+) · (.+)$/.exec(value)
    if (match)
        return qsTr("%1 项 · %2").arg(match[1]).arg(match[2])
    match = /^(?:Items: )?(\d+)$/.exec(value)
    if (match)
        return qsTr("%1 项").arg(match[1])
    match = /^Subfolders: (\d+)$/.exec(value)
    if (match)
        return qsTr("%1 个子文件夹").arg(match[1])
    match = /^(\d+) items?$/.exec(value)
    if (match)
        return qsTr("%1 项").arg(match[1])
    match = /^(\d+) hidden$/.exec(value)
    if (match)
        return qsTr("已隐藏 %1 项").arg(match[1])
    match = /^Results: (\d+)( · Truncated)?$/.exec(value)
    if (match) {
        return qsTr("%1 项结果").arg(match[1])
            + (match[2] ? " · " + qsTr("已截断") : "")
    }
    match = /^Files: (\d+) · Matches: (\d+)( · Truncated)?$/.exec(value)
    if (match) {
        return qsTr("%1 个文件 · %2 处匹配").arg(match[1]).arg(match[2])
            + (match[3] ? " · " + qsTr("已截断") : "")
    }
    match = /^(\d+) changes?$/.exec(value)
    if (match)
        return qsTr("%1 项变更").arg(match[1])
    match = /^(Copy|Move) (\d+) items? → (.+)$/.exec(value)
    if (match) {
        return qsTr("%1 %2 项 → %3")
            .arg(match[1] === "Copy" ? qsTr("复制") : qsTr("移动"))
            .arg(match[2]).arg(match[3])
    }
    match = /^(Folder|File|Symlink|Other) · (.+)$/.exec(value)
    if (match)
        return qsTr("%1 · %2").arg(line(match[1])).arg(match[2])
    match = /^Modified (.+)$/.exec(value)
    if (match)
        return qsTr("修改于 %1").arg(match[1])
    match = /^(Duration|Dimensions|Bitrate|Title|Artist|Album|Genre|Camera|Lens|Taken|Exposure|Aperture|ISO|Focal length|GPS): (.+)$/.exec(value)
    if (match) {
        const labels = {
            "Duration": qsTr("时长"),
            "Dimensions": qsTr("分辨率"),
            "Bitrate": qsTr("码率"),
            "Title": qsTr("标题"),
            "Artist": qsTr("艺术家"),
            "Album": qsTr("专辑"),
            "Genre": qsTr("流派"),
            "Camera": qsTr("相机"),
            "Lens": qsTr("镜头"),
            "Taken": qsTr("拍摄时间"),
            "Exposure": qsTr("曝光"),
            "Aperture": qsTr("光圈"),
            "ISO": qsTr("ISO"),
            "Focal length": qsTr("焦距"),
            "GPS": qsTr("位置")
        }
        return (labels[match[1]] || match[1]) + qsTr("：") + match[2]
    }
    match = /^Switched to branch (.+)$/.exec(value)
    if (match)
        return qsTr("已切换到分支 %1").arg(match[1])
    match = /^Created branch (.+)$/.exec(value)
    if (match)
        return qsTr("已创建分支 %1").arg(match[1])
    match = /^Could not create log directory: (.+)$/.exec(value)
    if (match)
        return qsTr("无法创建日志目录：%1").arg(match[1])
    match = /^Unsupported connection protocol: (.+)$/.exec(value)
    if (match)
        return qsTr("不支持的网络协议：%1").arg(match[1])
    match = /^(\d+) items? could not be tagged$/.exec(value)
    if (match)
        return qsTr("%1 项无法写入标签").arg(match[1])

    // Windows access-mask summaries join their parts with " & "; translate
    // the combination only when every part is a known right.
    if (value.indexOf(" & ") >= 0) {
        const rights = {
            "Read": qsTr("读取"),
            "Write": qsTr("写入"),
            "Execute": qsTr("执行"),
            "Delete": qsTr("删除"),
            "Change permissions": qsTr("更改权限"),
            "Take ownership": qsTr("取得所有权")
        }
        const parts = value.split(" & ")
        if (parts.every(part => rights[part]))
            return parts.map(part => rights[part]).join("、")
    }

    switch (value) {
    case "No matches": return qsTr("没有匹配项")
    case "No matching content": return qsTr("没有匹配内容")
    case "Current default": return qsTr("当前默认")
    case "Recommended apps": return qsTr("推荐应用")
    case "Other apps": return qsTr("其他应用")
    case "No searchable local location": return qsTr("没有可搜索的本地位置")
    case "Tags cannot be saved with files at this location and only apply within dae":
        return qsTr("此位置无法随文件保存标签，标签只在 dae 内生效")
    case "Could not locate the configuration directory": return qsTr("无法定位配置目录")
    case "A tag needs a name": return qsTr("标签需要名称")
    case "A tag name is limited to 32 characters": return qsTr("标签名称最多 32 个字符")
    case "Could not save tag definitions": return qsTr("无法保存标签定义")
    case "Could not export tag definitions": return qsTr("无法导出标签定义")
    case "Invalid tag definitions file": return qsTr("标签定义文件格式无效")
    case "Open in IDE":
    case "在 IDE 中打开":
        return qsTr("在 IDE 中打开")
    case "Invalid search query": return qsTr("搜索表达式无效")
    case "Invalid search expression": return qsTr("搜索表达式无效")
    case "Loading…": return qsTr("读取中…")
    case "Loading folder…": return qsTr("读取文件夹…")
    case "Opening as administrator…": return qsTr("以管理员身份打开…")
    case "Opening as administrator is only available for local folders":
        return qsTr("只有本地文件夹可以以管理员身份重试")
    case "No subfolders": return qsTr("没有子文件夹")
    case "Folder": return qsTr("文件夹")
    case "File": return qsTr("文件")
    case "Symlink": return qsTr("符号链接")
    case "Symbolic link": return qsTr("符号链接")
    case "Other": return qsTr("其他")
    case "Owner": return qsTr("所有者")
    case "Owning group": return qsTr("所属组")
    case "Mask": return qsTr("掩码")
    case "Full control": return qsTr("完全控制")
    case "Read": return qsTr("读取")
    case "Write": return qsTr("写入")
    case "Execute": return qsTr("执行")
    case "Delete": return qsTr("删除")
    case "Change permissions": return qsTr("更改权限")
    case "Take ownership": return qsTr("取得所有权")
    case "Could not read folder": return qsTr("无法读取文件夹")
    case "No path": return qsTr("没有路径")
    case "Closed": return qsTr("已关闭")
    case "Loading Trash…": return qsTr("读取回收站…")
    case "Could not read Trash": return qsTr("无法读取回收站")
    case "Trash is empty": return qsTr("回收站是空的")
    case "Searching…": return qsTr("搜索中…")
    case "Searching file contents…": return qsTr("搜索文件内容…")
    case "Creating…": return qsTr("新建中…")
    case "Renaming…": return qsTr("重命名中…")
    case "Moving to Trash…": return qsTr("移到回收站…")
    case "Deleting…": return qsTr("删除中…")
    case "Duplicating…": return qsTr("创建副本…")
    case "Creating shortcut…": return qsTr("创建快捷方式…")
    case "Copying…": return qsTr("复制中…")
    case "Moving…": return qsTr("移动中…")
    case "Compressing…": return qsTr("压缩中…")
    case "Extracting…": return qsTr("解压中…")
    case "Undoing…": return qsTr("撤销中…")
    case "Redoing…": return qsTr("重做中…")
    case "Restoring…": return qsTr("恢复中…")
    case "Deleting permanently…": return qsTr("永久删除中…")
    case "Emptying Trash…": return qsTr("清空回收站…")
    case "Opening…": return qsTr("正在打开…")
    case "Setting as default…": return qsTr("正在设为默认打开方式…")
    case "Calculating…": return qsTr("计算中…")
    case "Created": return qsTr("已创建")
    case "Renamed": return qsTr("已重命名")
    case "Moved to Trash": return qsTr("已移到回收站")
    case "Permanently deleted": return qsTr("已永久删除")
    case "Duplicated": return qsTr("已创建副本")
    case "Shortcut created": return qsTr("已创建快捷方式")
    case "Copied": return qsTr("已复制")
    case "Moved": return qsTr("已移动")
    case "Compressed": return qsTr("已压缩")
    case "Extracted": return qsTr("已解压")
    case "Undone": return qsTr("已撤销")
    case "Redone": return qsTr("已重做")
    case "Opened": return qsTr("已打开")
    case "Restored": return qsTr("已恢复")
    case "The templates folder does not exist": return qsTr("模板文件夹不存在")
    case "Could not read settings": return qsTr("无法读取设置")
    case "Trash emptied": return qsTr("已清空回收站")
    case "Installing fonts…": return qsTr("正在安装字体…")
    case "Mounting image…": return qsTr("正在挂载镜像…")
    case "Updating desktop background…": return qsTr("正在设置桌面背景…")
    case "Launching installer…": return qsTr("正在启动安装程序…")
    case "Launching uninstaller…": return qsTr("正在启动卸载程序…")
    case "Launching as administrator…": return qsTr("正在以管理员身份启动…")
    case "Launching…": return qsTr("正在启动…")
    case "Opening Registry Editor…": return qsTr("正在打开注册表编辑器…")
    case "Resolving target…": return qsTr("正在定位目标…")
    case "Running action…": return qsTr("正在执行动作…")
    case "Font installed": return qsTr("已安装字体")
    case "Fonts installed": return qsTr("已安装字体")
    case "Font installed for all users": return qsTr("已为所有用户安装字体")
    case "Fonts installed for all users": return qsTr("已为所有用户安装字体")
    case "Mounted": return qsTr("已挂载")
    case "Desktop background updated": return qsTr("已设为桌面背景")
    case "Installer launched": return qsTr("已启动安装程序")
    case "Uninstaller launched": return qsTr("已启动卸载程序")
    case "Launched as administrator": return qsTr("已以管理员身份启动")
    case "Script launched": return qsTr("已启动脚本")
    case "Registry editor launched": return qsTr("已打开注册表编辑器")
    case "Application launched": return qsTr("已启动应用")
    case "Opened target location": return qsTr("已定位到目标位置")
    case "Done": return qsTr("完成")
    case "Opened in system terminal": return qsTr("已在系统终端中打开")
    case "Added to favorites": return qsTr("已固定")
    case "Removed from favorites": return qsTr("已取消固定")
    case "Hidden from sidebar": return qsTr("已从侧栏隐藏")
    case "Restored hidden places": return qsTr("已恢复隐藏的位置")
    case "Connection removed": return qsTr("已移除连接")
    case "Cloud account removed": return qsTr("已移除云盘账户")
    case "Connection test succeeded": return qsTr("连接测试成功")
    case "Synced with remote": return qsTr("已同步远程仓库")
    case "Pulled remote updates": return qsTr("已拉取远程更新")
    case "Pushed to remote": return qsTr("已推送到远程")
    case "Fetched remote updates": return qsTr("已获取远程更新")
    case "Shortcuts saved": return qsTr("快捷键已保存")
    case "Terminal settings saved": return qsTr("终端设置已保存")
    case "Opened log directory": return qsTr("已打开日志目录")
    case "Enter a Client ID": return qsTr("请输入 Client ID")
    case "Unknown shortcut action": return qsTr("未知的快捷键操作")
    case "Invalid shortcut format": return qsTr("快捷键格式无效")
    case "Could not set the default file manager": return qsTr("无法设置默认文件管理器")
    case "Could not read the default file manager status": return qsTr("无法读取默认文件管理器状态")
    case "Nothing to undo": return qsTr("没有可撤销的操作")
    case "Nothing to redo": return qsTr("没有可重做的操作")
    case "Search is only available in local directories": return qsTr("搜索仅适用于本地目录")
    case "Content search is only available in local directories": return qsTr("内容搜索仅适用于本地目录")
    case "Trash is only available for local items": return qsTr("回收站仅适用于本地项目")
    case "Terminal can only open local directories": return qsTr("终端只能打开本地目录")
    case "Open With is only available for local items": return qsTr("打开方式仅适用于本地项目")
    case "This item no longer exists": return qsTr("此项已不存在")
    case "Office document is too large to preview.": return qsTr("Office 文档过大，无法预览")
    case "This Office document has no readable text.": return qsTr("此 Office 文档没有可显示的正文")
    case "This Office file cannot be read. It may be encrypted or damaged.": return qsTr("无法读取此 Office 文件，它可能已加密或已损坏")
    case "Legacy Office formats cannot be previewed. Save a .docx, .xlsx or .pptx copy first.": return qsTr("旧版 Office 格式无法预览，请先另存为 .docx、.xlsx 或 .pptx")
    case "This document format has no preview yet.": return qsTr("此文档格式暂不支持预览")
    case "Open With is not supported on this system": return qsTr("当前系统不支持打开方式")
    case "This application is no longer available": return qsTr("该应用已不可用")
    case "Could not open the file with this application": return qsTr("无法用此应用打开文件")
    case "Use the system dialog to change the default app": return qsTr("请在系统对话框中更改默认应用")
    case "The selected items are no longer in Trash": return qsTr("所选项目已不在回收站中")
    case "The item's original location could not be determined": return qsTr("无法确定项目的原始位置")
    case "Archive browsing is only available for local archives": return qsTr("浏览压缩包仅适用于本地压缩包")
    case "This archive is encrypted. Extract it with the password to browse its files": return qsTr("此压缩包已加密，请先输入密码解压再浏览")
    case "This archive format cannot be browsed. Use Extract instead": return qsTr("此压缩包格式不支持浏览，请使用解压")
    case "This file uses a compression method the archive viewer cannot read": return qsTr("此文件使用的压缩方法暂不支持读取")
    case "Archives are read-only. Extract the files to edit them": return qsTr("压缩包为只读，请解压后再编辑")
    case "An archive path is archive:<archive>!<inner path>": return qsTr("压缩包路径的格式为 archive:<压缩包>!<内部路径>")
    case "Install 7z, unrar, or bsdtar to open this archive format": return qsTr("请安装 7z、unrar 或 bsdtar 以查看此压缩包格式")
    case "This directory is not in a Git repository": return qsTr("此目录不在 Git 仓库中")
    case "Branch not found": return qsTr("找不到分支")
    case "A branch with this name already exists": return qsTr("同名分支已存在")
    case "Invalid branch name": return qsTr("分支名称无效")
    case "Cannot create a branch because the repository has no commits": return qsTr("仓库还没有提交，无法创建分支")
    case "No remote is configured for this repository": return qsTr("此仓库未配置远程")
    case "The current branch has no upstream branch": return qsTr("当前分支没有上游分支")
    case "HEAD is detached. Switch to a branch first.": return qsTr("HEAD 处于分离状态，请先切换到分支。")
    case "Could not switch branches. Commit or stash your local changes first.": return qsTr("无法切换分支，请先提交或暂存本地修改。")
    case "Could not create branch": return qsTr("无法创建分支")
    case "Could not fetch remote updates. Check the network connection and remote URL.": return qsTr("无法获取远程更新，请检查网络连接和远程地址。")
    case "Could not pull. Resolve local changes or conflicts first.": return qsTr("无法拉取，请先处理本地修改或冲突。")
    case "Could not push. Pull remote updates first.": return qsTr("无法推送，请先拉取远程更新。")
    case "Git was not found. Install Git first.": return qsTr("未找到 Git，请先安装 Git。")
    case "The server does not have the SFTP subsystem enabled": return qsTr("服务器未启用 SFTP 子系统")
    case "Could not connect to the server. Check the address, port, and network connection.": return qsTr("无法连接到服务器，请检查地址、端口和网络连接。")
    case "SFTP authentication failed. Check the username and password.": return qsTr("SFTP 认证失败，请检查用户名和密码。")
    case "The server rejected the connection. Enter your username and password, then try again.": return qsTr("服务器拒绝了连接，请输入用户名和密码后重试。")
    case "The server rejected the username or password": return qsTr("服务器拒绝了用户名或密码")
    case "SFTP requires a username. Enter one and try again.": return qsTr("SFTP 需要用户名，请填写后重试。")
    case "No cloud account is connected. Add a cloud account in the sidebar and complete authorization first.": return qsTr("未连接云盘账户，请先在侧栏添加云盘账户并完成授权。")
    case "No update is available to install": return qsTr("没有可安装的更新")
    case "No update has been released for this platform": return qsTr("当前平台尚未发布更新")
    case "Update package signature verification failed. Installation was blocked.": return qsTr("更新包签名验证失败，已阻止安装。")
    case "The update package is incomplete. The current version was kept.": return qsTr("更新包不完整，已保留当前版本。")
    case "This build does not support automatic updates": return qsTr("此版本不支持自动更新")
    case "This build has no updatable installation location": return qsTr("此版本没有可更新的安装位置")
    default: return detail(value)
    }
}

/// Translate the known prefixes and sentences produced by the error layer.
function detail(value) {
    // ACL editor failures, matched before the generic wrappers below so the
    // whole sentence lands in one piece.
    let match = /^Invalid input: Unknown user or group: (.+)$/.exec(value)
    if (match)
        return qsTr("无效输入：未知的用户或组 %1").arg(match[1])
    match = /^Invalid input: An ACL entry needs a user or group name$/.exec(value)
    if (match)
        return qsTr("无效输入：请填写用户或组名")
    match = /^Invalid input: The ACL entry no longer exists on the file; reload and try again$/.exec(value)
    if (match)
        return qsTr("无效输入：该条目已不在文件上，请重新加载后再试")
    match = /^Invalid input: Unknown permission preset: (.+)$/.exec(value)
    if (match)
        return qsTr("无效输入：未知的权限预设 %1").arg(match[1])
    match = /^Permission denied: Could not (read|write) the security descriptor \(error (\d+)\)$/.exec(value)
    if (match)
        return qsTr("权限被拒绝：无法%1安全描述符（错误 %2）")
            .arg(match[1] === "read" ? qsTr("读取") : qsTr("写入")).arg(match[2])
    match = /^Not supported on this platform: This file system does not support POSIX ACLs$/.exec(value)
    if (match)
        return qsTr("当前平台不支持：此文件系统不支持 POSIX ACL")
    match = /^Operation failed: Could not build the access control list: (.+)$/.exec(value)
    if (match)
        return qsTr("操作失败：无法构建访问控制列表：%1").arg(match[1])
    match = /^Operation failed: The ACL write was interrupted$/.exec(value)
    if (match)
        return qsTr("操作失败：ACL 写入被中断")

    match = /^Operation failed: (.+)$/.exec(value)
    if (match)
        return qsTr("操作失败：%1").arg(match[1])
    match = /^Permission denied: (.+)$/.exec(value)
    if (match)
        return qsTr("权限被拒绝：%1").arg(match[1])
    match = /^Invalid input: (.+)$/.exec(value)
    if (match)
        return qsTr("无效输入：%1").arg(match[1])
    match = /^Not supported on this platform: (.+)$/.exec(value)
    if (match)
        return qsTr("当前平台不支持：%1").arg(match[1])
    match = /^An item already exists at the destination: (.+)$/.exec(value)
    if (match)
        return qsTr("目标位置已存在同名项：%1").arg(match[1])
    match = /^The requested path was not found: (.+)$/.exec(value)
    if (match)
        return qsTr("找不到路径：%1").arg(match[1])
    match = /^The system could not open (.+)$/.exec(value)
    if (match)
        return qsTr("系统无法打开 %1").arg(match[1])
    match = /^Update check failed: (.+)$/.exec(value)
    if (match)
        return qsTr("检查更新失败：%1").arg(match[1])
    match = /^Update download failed: (.+)$/.exec(value)
    if (match)
        return qsTr("下载更新失败：%1").arg(match[1])
    match = /^Invalid update feed: (.+)$/.exec(value)
    if (match)
        return qsTr("更新源无效：%1").arg(match[1])
    match = /^Could not start the update installer: (.+)$/.exec(value)
    if (match)
        return qsTr("无法启动更新安装程序：%1").arg(match[1])
    return value
}

/// The type column's label (proposal §7.1.6). The extension-to-key mapping is
/// in `dae-qt::model::type_label`; the words are here so the column follows
/// the UI language like every other label in the shell.
function typeName(key) {
    switch (key) {
    case "Folder": return qsTr("文件夹")
    case "Link": return qsTr("链接")
    case "Other": return qsTr("其他")
    case "File": return qsTr("文件")
    case "QML source": return qsTr("QML 源码")
    case "Rust source": return qsTr("Rust 源码")
    case "TypeScript source": return qsTr("TypeScript 源码")
    case "TSX source": return qsTr("TSX 源码")
    case "JavaScript source": return qsTr("JavaScript 源码")
    case "JSX source": return qsTr("JSX 源码")
    case "Python source": return qsTr("Python 源码")
    case "Go source": return qsTr("Go 源码")
    case "C source": return qsTr("C 源码")
    case "C header": return qsTr("C 头文件")
    case "C++ source": return qsTr("C++ 源码")
    case "C++ header": return qsTr("C++ 头文件")
    case "C# source": return qsTr("C# 源码")
    case "Java source": return qsTr("Java 源码")
    case "Kotlin source": return qsTr("Kotlin 源码")
    case "Swift source": return qsTr("Swift 源码")
    case "Ruby source": return qsTr("Ruby 源码")
    case "PHP source": return qsTr("PHP 源码")
    case "Lua source": return qsTr("Lua 源码")
    case "Shell script": return qsTr("Shell 脚本")
    case "PowerShell script": return qsTr("PowerShell 脚本")
    case "Batch file": return qsTr("批处理文件")
    case "SQL script": return qsTr("SQL 脚本")
    case "HTML": return qsTr("HTML 文档")
    case "Stylesheet": return qsTr("样式表")
    case "JSON": return qsTr("JSON 文件")
    case "TOML": return qsTr("TOML 文件")
    case "YAML": return qsTr("YAML 文件")
    case "XML": return qsTr("XML 文件")
    case "Plain text": return qsTr("纯文本")
    case "Markdown": return qsTr("Markdown 文档")
    case "Log": return qsTr("日志")
    case "Config": return qsTr("配置文件")
    case "Word document": return qsTr("Word 文档")
    case "Rich text": return qsTr("富文本文档")
    case "Document": return qsTr("文档")
    case "Excel workbook": return qsTr("Excel 工作簿")
    case "Spreadsheet": return qsTr("电子表格")
    case "CSV": return qsTr("CSV 表格")
    case "TSV": return qsTr("TSV 表格")
    case "PowerPoint": return qsTr("PowerPoint 演示文稿")
    case "Presentation": return qsTr("演示文稿")
    case "PDF document": return qsTr("PDF 文档")
    case "EPUB book": return qsTr("EPUB 电子书")
    case "Application": return qsTr("应用程序")
    case "Image": return qsTr("图片")
    case "Video": return qsTr("视频")
    case "Audio": return qsTr("音频")
    case "Archive": return qsTr("压缩包")
    case "Source code": return qsTr("源代码")
    case "Text": return qsTr("文本")
    case "Font": return qsTr("字体")
    default: return key
    }
}

/// A file family's short label, for the inspector's distribution rows
/// (proposal §11.5). `dae-qt::model::category_of()` returns these ids; they
/// are coarser than `typeName()`, because a distribution sums whole families
/// rather than naming one entry's format.
function familyName(id) {
    switch (id) {
    case "folder": return qsTr("文件夹")
    case "document": return qsTr("文档")
    case "spreadsheet": return qsTr("表格")
    case "presentation": return qsTr("演示文稿")
    case "pdf": return "PDF"
    case "image": return qsTr("图片")
    case "video": return qsTr("视频")
    case "audio": return qsTr("音频")
    case "archive": return qsTr("压缩包")
    case "code": return qsTr("代码")
    case "text": return qsTr("文本")
    case "font": return qsTr("字体")
    case "executable": return qsTr("应用")
    case "link": return qsTr("链接")
    case "other": return qsTr("其他")
    // Files whose extension has no family still count in the distribution;
    // label them the same way the type column labels an unknown file.
    case "file": return qsTr("文件")
    default: return id
    }
}
