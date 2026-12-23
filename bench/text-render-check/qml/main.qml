pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Window

// One fixed text block; the process owns the text-render mode and DPR so the
// capture filename can carry both without putting a label into the pixels.
Window {
    id: root

    width: 760
    height: 512
    visible: true
    color: root.useAlpha ? "transparent" : root.bgColor
    flags: root.useAlpha
        ? (Qt.Window | Qt.FramelessWindowHint)
        : Qt.Window
    title: "dae text render check"

    readonly property string mode: probeMode
    readonly property string outPath: probeOut
    readonly property bool useAlpha: probeAlpha
    readonly property bool isDark: probeTheme === "dark"
    readonly property color bgColor: isDark ? "#1d1d1d" : "#ffffff"
    readonly property color ink: isDark ? "#e6e9ef" : "#1c1e23"
    readonly property color inkMuted: isDark ? "#a5abb6" : "#505358"
    readonly property color inkSubtle: isDark ? "#8b929e" : "#6b6d72"

    Rectangle {
        anchors.fill: parent
        color: root.bgColor
    }

    Column {
        x: 24
        y: 20
        width: parent.width - 48
        spacing: 10

        // 13 px row name + 12 px metadata: the list's main pair.
        Row {
            spacing: 8
            Text {
                text: "设计稿_终版_v3.psd"
                color: root.ink
                font.family: "Google Sans Flex"
                font.pixelSize: 13
                font.weight: 450
                textFormat: Text.PlainText
            }
            Text {
                text: ".psd"
                color: root.inkSubtle
                font.family: "Google Sans Flex"
                font.pixelSize: 12
                textFormat: Text.PlainText
            }
            Text {
                text: "2026-12-21 17:47 · 1.2 MB"
                color: root.inkMuted
                font.family: "Google Sans Flex"
                font.pixelSize: 12
                font.features: ({ "tnum": 1 })
                textFormat: Text.PlainText
            }
        }

        // Mixed CJK/Latin document row, inherited application font.
        Text {
            text: "季度报告_2026Q4_最终版.docx — 修改日期 2026年12月21日 17:47 · 12 项"
            color: root.ink
            font.pixelSize: 13
            font.weight: 400
            textFormat: Text.PlainText
        }

        // 12 px labels and shortcut hints.
        Text {
            text: "按名称分组 / 已选择 3 项 / Ctrl+Shift+N / 保存 取消 删除 重命名"
            color: root.ink
            font.pixelSize: 12
            font.weight: 500
            textFormat: Text.PlainText
        }

        // 11 px micro line: Latin + numbers, the size most likely to blur.
        Text {
            text: "The quick brown fox jumps over the lazy dog 0123456789"
            color: root.inkMuted
            font.family: "Google Sans Flex"
            font.pixelSize: 11
            font.weight: 400
            textFormat: Text.PlainText
        }

        // 13 px Latin and Chinese side by side, weights 400 / 450 / 500.
        Text {
            text: "Documents and Settings · Desktop · Downloads · Pictures · Music"
            color: root.ink
            font.pixelSize: 13
            font.weight: 400
            textFormat: Text.PlainText
        }

        Text {
            text: "没有排队中的传输 查找项目 名称 大小 修改日期"
            color: root.ink
            font.pixelSize: 13
            font.weight: 450
            textFormat: Text.PlainText
        }

        // 12 px Chinese at weight 600 (the strongest UI weight).
        Text {
            text: "保存  取消  删除  重命名  移动到…  复制路径"
            color: root.ink
            font.pixelSize: 12
            font.weight: 600
            textFormat: Text.PlainText
        }

        // 12 px mono path + 13 px mono code.
        Text {
            text: "K:\\code\\dae\\qml\\FileList.qml"
            color: root.inkMuted
            font.family: "Google Sans Code"
            font.pixelSize: 12
            font.weight: 400
            textFormat: Text.PlainText
        }

        Text {
            text: "fn main() { println!(\"hello\"); } // 17:47:08"
            color: root.ink
            font.family: "Google Sans Code"
            font.pixelSize: 13
            font.weight: 400
            textFormat: Text.PlainText
        }

        // 14 px body, the largest common UI line.
        Text {
            text: "This is a filename that is long enough to need middle elision.document.pdf"
            color: root.ink
            font.pixelSize: 14
            font.weight: 400
            textFormat: Text.PlainText
        }

        // Two 15–17 px heading lines.
        Text {
            text: "检查器 · 右侧预览面板"
            color: root.ink
            font.pixelSize: 17
            font.weight: 500
            textFormat: Text.PlainText
        }
    }

    Timer {
        interval: 500
        running: true
        repeat: false
        onTriggered: {
            root.contentItem.grabToImage(function (result) {
                if (!result.saveToFile(root.outPath))
                    console.error("text_probe: could not save " + root.outPath)
                Qt.quit()
            })
        }
    }
}
