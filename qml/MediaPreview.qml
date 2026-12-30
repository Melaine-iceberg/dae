pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Shapes
import QtMultimedia

// In-pane playback for the selected audio or video file.
//
// Loaded through a `Loader` from Inspector so a build without Qt
// Multimedia degrades to the metadata card instead of failing the whole pane.
// Nothing plays until the user asks: a selection change must not make noise.
Item {
    id: root

    property string mediaUrl: ""
    property string mediaKind: "video"
    property string posterSource: ""
    property bool dark: true
    property color accent: Theme.accent
    property color textColor: Theme.ink
    property color mutedColor: Theme.inkSecondary
    property color sectionColor: Theme.inset
    property color hairline: Theme.hairline
    /// The play triangle sits on an accent plate, so its ink has to follow the
    /// resolved accent rather than stay white (§6.1.4).
    readonly property color playInk: Theme.inkOnAccent

    property bool muted: false
    /// Enables GPU mipmap downsampling + CAS adaptive sharpening (or Catmull-Rom
    /// bicubic reconstruction when upscaling). Disabled automatically for HDR
    /// streams so 10-bit PQ/HLG output stays untouched.
    property bool enhanceEnabled: true
    /// True once playback has started, so the poster steps aside for the
    /// video output (which stays black until the first frame arrives).
    property bool started: false
    /// Height the pane has set aside for the preview. Video grows into it; an
    /// audio clip keeps its fixed surface and centres its icon there.
    property real contentHeight: 0

    readonly property real dpr: Math.max(1, Screen.devicePixelRatio)
    readonly property int nativeWidth: videoSink.videoSink ? videoSink.videoSink.videoSize.width : 0
    readonly property int nativeHeight: videoSink.videoSink ? videoSink.videoSink.videoSize.height : 0
    readonly property bool isHdr: {
        const val = player.metaData.value(MediaMetaData.HasHdrContent)
        return val === true
    }
    readonly property int outPhysW: Math.max(1, Math.round(surface.width * root.dpr))
    readonly property int outPhysH: Math.max(1, Math.round(surface.height * root.dpr))
    readonly property real fitScale: {
        if (!root.video || root.nativeWidth <= 0 || root.nativeHeight <= 0
                || surface.width <= 1 || surface.height <= 1)
            return 1.0
        return Math.min(surface.width / root.nativeWidth, surface.height / root.nativeHeight)
    }
    readonly property bool isUpscaling: root.nativeWidth > 0 && root.nativeHeight > 0
        && (root.fitScale * root.dpr) > 1.02
    /// Capture resolution for the mipmapped offscreen pass:
    /// - Upscaling: capture so the fitted video lands at 1:1 native pixels (no
    ///   pre-blur before Catmull-Rom reconstruction).
    /// - Downscaling: capture up to 2x physical output pixels (capped at native
    ///   and 3840) so trilinear mipmaps + output-space CAS stay crisp without
    ///   unnecessary 4K FBO overhead in a narrow pane.
    readonly property real captureScale: {
        if (!root.video || root.nativeWidth <= 0 || root.nativeHeight <= 0
                || surface.width <= 1 || surface.height <= 1)
            return 1.0
        const nativeScale = 1.0 / Math.max(0.01, root.fitScale)
        if (root.isUpscaling)
            return nativeScale
        const minDownScale = 1280 / Math.max(1, surface.width, surface.height)
        return Math.min(nativeScale, Math.max(root.dpr * 2.0, minDownScale))
    }
    readonly property real capClamp: Math.min(1.0,
        3840 / Math.max(1, surface.width * root.captureScale, surface.height * root.captureScale))
    readonly property int captureW: Math.max(1, Math.round(surface.width * root.captureScale * root.capClamp))
    readonly property int captureH: Math.max(1, Math.round(surface.height * root.captureScale * root.capClamp))
    readonly property bool enhanceActive: root.video && root.started && root.enhanceEnabled
        && !root.isHdr && root.nativeWidth > 0 && root.nativeHeight > 0
        && root.nativeWidth <= 4096 && root.nativeHeight <= 4096
        && enhancedShader.status !== ShaderEffect.Error

    /// True from the moment playback is asked for until it starts. A build with
    /// no usable backend accepts the request and then does nothing, with no
    /// error and no status change — this is what makes that silence visible.
    property bool playRequested: false
    /// Playback was requested and the player never left `NoMedia`. Set by
    /// `backendProbe`, cleared by a selection change or a successful start.
    property bool backendUnavailable: false

    readonly property bool video: mediaKind === "video"
    readonly property bool playing: player.playbackState === MediaPlayer.PlayingState
    readonly property bool failed: player.error !== MediaPlayer.NoError
    /// Nothing will play here: either the player reported an error, or no
    /// backend answered at all.
    readonly property bool unplayable: root.failed || root.backendUnavailable
    /// What the surface says instead of a frame. Qt's own error string names a
    /// missing codec or an unreadable file; the backend case has no string, so
    /// it names the runtime the platform needs to install.
    readonly property string failureText: {
        if (root.failed)
            return player.errorString !== ""
                ? qsTr("无法播放此文件：") + player.errorString
                : qsTr("无法播放此文件")
        if (root.backendUnavailable)
            return Qt.platform.os === "linux"
                ? qsTr("无法开始播放：缺少多媒体后端或 GStreamer 解码插件（gstreamer1.0-plugins-base / -good / -libav）")
                : qsTr("无法开始播放：缺少多媒体后端")
        return ""
    }
    readonly property real progress: player.duration > 0
        ? Math.max(0, Math.min(1, player.position / player.duration)) : 0
    readonly property bool loading: player.mediaStatus === MediaPlayer.LoadingMedia
        || player.mediaStatus === MediaPlayer.StalledMedia
        || player.mediaStatus === MediaPlayer.BufferingMedia

    implicitHeight: layout.implicitHeight

    component PlayTriangle: Shape {
        id: triangle

        property color tint: Theme.inkOnAccent

        preferredRendererType: Shape.CurveRenderer

        ShapePath {
            strokeWidth: -1
            fillColor: triangle.tint
            startX: 0
            startY: 0
            PathLine { x: triangle.width; y: triangle.height * 0.5 }
            PathLine { x: 0; y: triangle.height }
        }
    }

    function durationLabel(milliseconds: real): string {
        if (!(milliseconds > 0))
            return "0:00"
        const total = Math.floor(milliseconds / 1000)
        const hours = Math.floor(total / 3600)
        const minutes = Math.floor((total % 3600) / 60)
        const seconds = total % 60
        const pad = value => value < 10 ? "0" + value : "" + value
        return hours > 0
            ? hours + ":" + pad(minutes) + ":" + pad(seconds)
            : minutes + ":" + pad(seconds)
    }

    function togglePlayback(): void {
        if (unplayable)
            return
        if (playing) {
            player.pause()
            return
        }
        if (player.mediaStatus === MediaPlayer.EndOfMedia)
            player.position = 0
        playRequested = true
        player.play()
    }

    function seekTo(x: real, width: real): void {
        if (!player.seekable || !(player.duration > 0) || width <= 0)
            return
        const ratio = Math.max(0, Math.min(1, x / width))
        player.position = Math.round(ratio * player.duration)
    }

    onMediaUrlChanged: {
        player.stop()
        started = false
        playRequested = false
        backendUnavailable = false
    }

    /// Two seconds of `NoMedia` after a play request is the signature of a
    /// backend that never loaded: a working backend moves to `LoadingMedia`
    /// even for a file it will reject, and a rejected file sets `error`.
    Timer {
        id: backendProbe
        interval: 2000
        repeat: false
        running: root.playRequested && !root.playing && !root.failed
            && player.mediaStatus === MediaPlayer.NoMedia
        onTriggered: root.backendUnavailable = true
    }

    Column {
        id: layout
        width: parent.width
        spacing: 6

        Rectangle {
            id: surface
            width: parent.width
            // The track and the transport below the surface stay fixed; the
            // video takes the rest of the height the pane offers.
            height: root.video ? Math.max(76, Math.round((root.contentHeight - 52) * root.dpr) / root.dpr) : 76
            radius: Theme.radiusMd
            color: root.sectionColor
            border.width: 1
            border.color: root.hairline
            clip: true

            // Keep `VideoOutput` full-size for `ShaderEffectSource` when clarity
            // enhancement is active (`hideSource` prevents drawing it twice).
            // When inactive (before playback, HDR, or shader fallback), it fills
            // `surface` directly as before.
            VideoOutput {
                id: videoSink
                anchors.centerIn: parent
                width: root.enhanceActive ? root.captureW : parent.width
                height: root.enhanceActive ? root.captureH : parent.height
                visible: root.video
                fillMode: VideoOutput.PreserveAspectFit
            }

            ShaderEffectSource {
                id: videoTex
                sourceItem: root.enhanceActive ? videoSink : null
                live: root.enhanceActive
                hideSource: root.enhanceActive
                smooth: true
                mipmap: !root.isUpscaling
                textureSize: Qt.size(root.captureW, root.captureH)
                visible: false
            }

            ShaderEffect {
                id: enhancedShader
                anchors.fill: parent
                visible: root.enhanceActive
                property variant source: videoTex
                property vector2d srcSize: Qt.vector2d(root.captureW, root.captureH)
                property vector2d outSize: Qt.vector2d(root.outPhysW, root.outPhysH)
                property real sharpness: root.isUpscaling ? 0.30 : 0.38
                property real mode: root.isUpscaling ? 1.0 : 0.0
                fragmentShader: Qt.resolvedUrl("shaders/video_sharp.frag.qsb")
            }

            Image {
                id: poster
                anchors.fill: parent
                source: root.video ? root.posterSource : ""
                fillMode: Image.PreserveAspectFit
                asynchronous: true
                smooth: true
                mipmap: false
                cache: false
                retainWhileLoading: true
                /// Keep the previous poster up until the new one decodes, so
                /// changing the selection does not flash a black surface.
                visible: root.video && !root.started
                    && (status === Image.Ready
                        || (status === Image.Loading && poster.hadPoster))

                property bool hadPoster: false
                onStatusChanged: if (status === Image.Ready) hadPoster = true
                onSourceChanged: if (source === "") hadPoster = false
            }

            /// No poster, no album art: the family glyph is what the player
            /// has to show. Drawn at 44 dp so the family mark reads.
            FileIcon {
                visible: !root.video
                anchors.centerIn: parent
                edge: 44
                category: "audio"
            }

            Item {
                visible: root.video && !root.started && !root.unplayable
                anchors.centerIn: parent
                width: 52
                height: 52

                Rectangle {
                    anchors.fill: parent
                    radius: width / 2
                    color: root.accent
                    opacity: 0.92
                }

                PlayTriangle {
                    anchors.centerIn: parent
                    width: 16
                    height: Theme.controlXs
                    tint: root.playInk
                }

                MouseArea {
                    anchors.fill: parent
                    cursorShape: Qt.PointingHandCursor
                    onClicked: root.togglePlayback()

                    Accessible.role: Accessible.Button
                    Accessible.name: qsTr("播放")
                    Accessible.onPressAction: root.togglePlayback()
                }
            }

            MouseArea {
                anchors.fill: parent
                enabled: !root.video || (root.started && !root.unplayable)
                cursorShape: Qt.PointingHandCursor
                onClicked: root.togglePlayback()

                /// The surface behind the disc is the same action again, so it
                /// is a pointer convenience and not a second control.
                Accessible.ignored: true
            }

            Text {
                anchors.centerIn: parent
                width: parent.width - 24
                visible: root.failureText !== ""
                text: root.failureText
                color: Theme.danger
                font.pixelSize: Theme.typeMicro
                horizontalAlignment: Text.AlignHCenter
                wrapMode: Text.Wrap
            }

            // Lightweight resolution / clarity badge while playing or ready.
            Rectangle {
                readonly property bool hasVideoSize: root.nativeWidth > 0 && root.nativeHeight > 0
                readonly property bool hasPosterSize: !root.started && poster.status === Image.Ready
                    && poster.implicitWidth > 0 && poster.implicitHeight > 0
                visible: root.video && (hasVideoSize || hasPosterSize)
                anchors.left: parent.left
                anchors.bottom: parent.bottom
                anchors.margins: 8
                radius: height / 2
                height: 20
                width: videoInfoText.implicitWidth + 12
                color: Qt.rgba(Theme.black.r, Theme.black.g, Theme.black.b, 0.72)

                Text {
                    id: videoInfoText
                    anchors.centerIn: parent
                    text: root.nativeWidth > 0 && root.nativeHeight > 0
                        ? (root.nativeWidth + " × " + root.nativeHeight
                            + (root.isHdr ? " · HDR" : (root.enhanceActive ? qsTr(" · 锐化") : "")))
                        : (qsTr("封面 ") + poster.implicitWidth + " × " + poster.implicitHeight)
                    color: Theme.inkOnSolid
                    font.family: Theme.monoFamily
                    font.pixelSize: Theme.typeMicro
                    font.features: { "tnum": 1 }
                }
            }

            Text {
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                anchors.margins: 8
                visible: root.video && root.started && root.playing
                text: root.durationLabel(player.position)
                color: Theme.inkOnAccent
                font.pixelSize: Theme.typeMicro
            }
        }

        Item {
            width: parent.width
            height: 14

            Rectangle {
                id: track
                anchors.verticalCenter: parent.verticalCenter
                width: parent.width
                height: 4
                radius: Theme.radiusSm
                color: Theme.line
            }

            Rectangle {
                anchors.verticalCenter: parent.verticalCenter
                width: Math.round(track.width * root.progress)
                height: 4
                radius: Theme.radiusSm
                color: root.accent
            }

            Rectangle {
                x: Math.round(track.width * root.progress - width / 2)
                anchors.verticalCenter: parent.verticalCenter
                width: 10
                height: 10
                radius: Theme.radiusSm
                color: root.accent
                visible: player.seekable
            }

            MouseArea {
                anchors.fill: parent
                enabled: player.seekable
                cursorShape: Qt.PointingHandCursor

                /// Dragging is the pointer's way to seek; the name is what a
                /// reader gets, and the position is already in the clock beside
                /// the transport.
                Accessible.role: Accessible.Slider
                Accessible.name: qsTr("播放进度")

                onPressed: function (mouse) {
                    root.seekTo(mouse.x, width)
                }
                onPositionChanged: function (mouse) {
                    if (pressed)
                        root.seekTo(mouse.x, width)
                }
            }
        }

        Item {
            width: parent.width
            height: Theme.controlMd

            Rectangle {
                id: playButton
                anchors.left: parent.left
                anchors.verticalCenter: parent.verticalCenter
                width: 26
                height: Theme.controlMd
                radius: Theme.radiusSm
                color: root.accent
                opacity: root.unplayable ? 0.4 : 1

                PlayTriangle {
                    anchors.centerIn: parent
                    width: 9
                    height: 11
                    visible: !root.playing
                    tint: root.playInk
                }

                Row {
                    anchors.centerIn: parent
                    spacing: 3
                    visible: root.playing

                    Rectangle {
                        width: 3
                        height: 11
                        radius: Theme.radiusSm
                        color: Theme.inkOnAccent
                    }

                    Rectangle {
                        width: 3
                        height: 11
                        radius: Theme.radiusSm
                        color: Theme.inkOnAccent
                    }
                }

                MouseArea {
                    anchors.fill: parent
                    enabled: !root.unplayable
                    cursorShape: Qt.PointingHandCursor
                    onClicked: root.togglePlayback()

                    Accessible.role: Accessible.Button
                    Accessible.name: root.playing ? qsTr("暂停") : qsTr("播放")
                    Accessible.onPressAction: root.togglePlayback()
                }
            }

            Text {
                anchors.left: playButton.right
                anchors.leftMargin: 8
                anchors.verticalCenter: parent.verticalCenter
                text: root.durationLabel(player.position) + " / "
                    + (player.duration > 0 ? root.durationLabel(player.duration) : "--:--")
                color: root.mutedColor
                font.pixelSize: Theme.typeMicro
                font.family: Theme.monoFamily
            }

            Text {
                id: enhanceToggle
                visible: root.video && !root.isHdr
                anchors.right: muteToggle.left
                anchors.rightMargin: 12
                anchors.verticalCenter: parent.verticalCenter
                text: root.enhanceEnabled ? qsTr("增强") : qsTr("原画")
                color: root.enhanceEnabled ? root.accent : root.mutedColor
                font.pixelSize: Theme.typeMicro
                font.weight: root.enhanceEnabled ? Font.Medium : Font.Normal

                MouseArea {
                    anchors.fill: parent
                    anchors.margins: -4
                    cursorShape: Qt.PointingHandCursor
                    onClicked: root.enhanceEnabled = !root.enhanceEnabled

                    Accessible.role: Accessible.Button
                    Accessible.name: root.enhanceEnabled ? qsTr("切换为原画") : qsTr("开启清晰度增强")
                    Accessible.onPressAction: root.enhanceEnabled = !root.enhanceEnabled
                }
            }

            Text {
                id: muteToggle
                anchors.right: parent.right
                anchors.verticalCenter: parent.verticalCenter
                text: root.muted ? qsTr("取消静音") : qsTr("静音")
                color: root.mutedColor
                font.pixelSize: Theme.typeMicro

                MouseArea {
                    anchors.fill: parent
                    cursorShape: Qt.PointingHandCursor
                    onClicked: root.muted = !root.muted

                    /// The word is the label; pressing it is the action.
                    Accessible.role: Accessible.Button
                    Accessible.name: root.muted ? qsTr("取消静音") : qsTr("静音")
                    Accessible.onPressAction: root.muted = !root.muted
                }
            }
        }
    }

    MediaPlayer {
        id: player
        source: root.mediaUrl

        audioOutput: AudioOutput {
            muted: root.muted
        }

        videoOutput: videoSink

        onPlayingChanged: {
            if (playing) {
                root.started = true
                // A backend did answer after all: drop a probe verdict from an
                // earlier selection or a slow start.
                root.backendUnavailable = false
            }
        }
    }
}
