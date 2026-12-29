.pragma library

// token -> ShellWindow. A shared JS library is one instance per QQmlEngine, so
// every window in this process sees the same map. The map is how a tab dropped
// on another window finds the QML object that has to adopt it.
var windows = ({})

// The window that was last active. An external activation goes there first so
// a torn-off window, not always the original one, receives the new tab.
var lastActiveToken = ""

// Tab factory registered by the root (firstWindow) so every Tab object lives
// in a QQmlContext that outlives any TearOffWindow it may later move out of.
var tabFactory = null

function registerTabFactory(factory) {
    if (!tabFactory && factory)
        tabFactory = factory
}

function createTabObject() {
    return tabFactory ? tabFactory() : null
}

// Window factory registered by the root (firstWindow) so every TearOffWindow
// lives in a QQmlContext that outlives whichever TearOffWindow tore it off.
var windowFactory = null

function registerWindowFactory(factory) {
    if (!windowFactory && factory)
        windowFactory = factory
}

function createWindowObject(properties) {
    return windowFactory ? windowFactory(properties) : null
}

function register(token, window) {
    windows[token] = window
}

function unregister(token) {
    delete windows[token]
    if (lastActiveToken === token)
        lastActiveToken = ""
}

// How many windows this process still has. The last one to close is what marks
// the session clean, so the next launch does not report a crash.
function count() {
    var total = 0
    for (var token in windows) {
        if (Object.prototype.hasOwnProperty.call(windows, token))
            total += 1
    }
    return total
}

function windowFor(token) {
    return token ? (windows[token] || null) : null
}

// The drop a running tab drag is about to become.
//
// A window's DropArea only records where the tab landed. The source applies
// the move after the platform's drag loop returns, so neither tab list is
// mutated while that modal loop is still dispatching events.
var tabDrop = null

function recordTabDrop(sourceToken, sourceIndex, targetToken, x, y, onStrip, slot) {
    tabDrop = {
        "sourceToken": sourceToken,
        "sourceIndex": sourceIndex,
        "targetToken": targetToken,
        "x": x,
        "y": y,
        "onStrip": onStrip,
        "slot": slot
    }
}

// The running tab drag's source metrics. The destination strip needs the
// dragged chip's width and grab offset to open a gap the size of that tab
// while the platform drag loop is still running.
var tabDrag = null

function recordTabDrag(token, width, grabX) {
    tabDrag = {
        "token": token,
        "width": width,
        "grabX": grabX
    }
}

function tabDragFor(token) {
    return tabDrag !== null && tabDrag.token === token ? tabDrag : null
}

function clearTabDrag() {
    tabDrag = null
}

function takeTabDrop() {
    var drop = tabDrop
    tabDrop = null
    return drop
}

function clearTabDrop() {
    tabDrop = null
}

function noteActive(token, active) {
    if (active && token)
        lastActiveToken = token
}

// The window that should handle an external activation: the last active one,
// then the main window if it is still alive, then any remaining window.
function activationTarget() {
    if (lastActiveToken && windows[lastActiveToken])
        return windows[lastActiveToken]
    if (windows["dae-main"])
        return windows["dae-main"]
    for (var token in windows) {
        if (Object.prototype.hasOwnProperty.call(windows, token))
            return windows[token]
    }
    return null
}

function normalizePath(path) {
    if (!path)
        return ""
    var text = String(path).replace(/\\/g, "/")
    while (text.length > 1 && text.charAt(text.length - 1) === "/")
        text = text.substring(0, text.length - 1)
    // Local Windows and UNC paths are case-insensitive; POSIX paths are not.
    if (/^[a-zA-Z]:/.test(text) || text.indexOf("//") === 0)
        text = text.toLowerCase()
    return text
}

function isSamePath(a, b) {
    return normalizePath(a) === normalizePath(b)
}

// An external activation restores a tab that already shows the target instead
// of opening a copy of the same folder. Search every window, not only the one
// that happened to be active last.
function findOpenTab(path) {
    for (var token in windows) {
        if (!Object.prototype.hasOwnProperty.call(windows, token))
            continue
        var window = windows[token]
        var tabs = window.tabs || []
        for (var index = 0; index < tabs.length; index += 1) {
            // Overview, space and trash tabs keep the last folder path in
            // their listing, but they are not showing it; only a folder
            // surface may satisfy an external activation.
            if (tabs[index].folder && isSamePath(tabs[index].listing.path, path))
                return { "token": token, "index": index }
        }
    }
    return null
}
