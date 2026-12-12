// SPDX-License-Identifier: GPL-3.0-only
// ZenithOS Obsidian + Rust Amber SDDM Greeter (Qt6 / KDE Plasma 6 Wayland)

import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

Rectangle {
    id: root
    width: 1920
    height: 1080
    color: "#0F1117"

    property int selectedSession: sessionModel.lastIndex
    property string errorMessage: ""

    Image {
        id: wallpaper
        anchors.fill: parent
        source: config.background || "/usr/share/wallpapers/ZenithObsidian/contents/images/3840x2160.svg"
        fillMode: Image.PreserveAspectCrop
        smooth: true
    }

    Rectangle {
        anchors.fill: parent
        color: "#0F1117"
        opacity: 0.35
    }

    // Top Clock & Date Hero
    ColumnLayout {
        anchors.top: parent.top
        anchors.topMargin: 72
        anchors.horizontalCenter: parent.horizontalCenter
        spacing: 6

        Text {
            id: clockLabel
            Layout.alignment: Qt.AlignHCenter
            text: Qt.formatTime(new Date(), "HH:mm")
            color: "#F1F5F9"
            font.family: config.font || "Inter"
            font.pixelSize: 64
            font.weight: Font.Bold
        }

        Text {
            id: dateLabel
            Layout.alignment: Qt.AlignHCenter
            text: Qt.formatDate(new Date(), "dddd, dd MMMM yyyy")
            color: "#94A3B8"
            font.family: config.font || "Inter"
            font.pixelSize: 16
        }

        Timer {
            interval: 1000
            running: true
            repeat: true
            onTriggered: {
                var now = new Date()
                clockLabel.text = Qt.formatTime(now, "HH:mm")
                dateLabel.text = Qt.formatDate(now, "dddd, dd MMMM yyyy")
            }
        }
    }

    // Center Glass Login Card
    Rectangle {
        id: loginCard
        width: 400
        height: 410
        anchors.centerIn: parent
        radius: 16
        color: "#E6161B26"
        border.width: 1
        border.color: "#2A3347"

        ColumnLayout {
            anchors.fill: parent
            anchors.margins: 28
            spacing: 12

            Image {
                Layout.alignment: Qt.AlignHCenter
                Layout.preferredWidth: 56
                Layout.preferredHeight: 56
                source: "/usr/share/pixmaps/zenithos-logo.svg"
                fillMode: Image.PreserveAspectFit
                smooth: true
            }

            Text {
                Layout.alignment: Qt.AlignHCenter
                text: "ZENITH OS"
                color: "#E85D2A"
                font.family: config.font || "Inter"
                font.pixelSize: 20
                font.weight: Font.ExtraBold
                font.letterSpacing: 3
            }

            Text {
                Layout.alignment: Qt.AlignHCenter
                text: "Hybrid Rust • Btrfs • KDE Plasma 6"
                color: "#94A3B8"
                font.family: config.monoFont || "JetBrainsMono Nerd Font"
                font.pixelSize: 11
            }

            // Username Field
            TextField {
                id: userInput
                Layout.fillWidth: true
                height: 44
                text: userModel.lastUser
                placeholderText: "Username"
                color: "#F1F5F9"
                placeholderTextColor: "#64748B"
                font.family: config.font || "Inter"
                font.pixelSize: 14
                leftPadding: 14
                background: Rectangle {
                    radius: 10
                    color: "#1E2534"
                    border.width: 1
                    border.color: userInput.activeFocus ? "#38BDF8" : "#2A3347"
                }
                Keys.onReturnPressed: passwordInput.forceActiveFocus()
            }

            // Password Field
            TextField {
                id: passwordInput
                Layout.fillWidth: true
                height: 44
                echoMode: TextInput.Password
                placeholderText: "Password"
                color: "#F1F5F9"
                placeholderTextColor: "#64748B"
                font.family: config.font || "Inter"
                font.pixelSize: 14
                leftPadding: 14
                focus: true
                background: Rectangle {
                    radius: 10
                    color: "#1E2534"
                    border.width: 1
                    border.color: passwordInput.activeFocus ? "#E85D2A" : "#2A3347"
                }
                Keys.onReturnPressed: sddm.login(userInput.text, passwordInput.text, selectedSession)
            }

            // Session Selector
            ComboBox {
                id: sessionBox
                Layout.fillWidth: true
                height: 38
                model: sessionModel
                textRole: "name"
                currentIndex: selectedSession
                onCurrentIndexChanged: selectedSession = currentIndex
            }

            // Sign In CTA
            Button {
                Layout.fillWidth: true
                height: 44
                text: "Unlock Session"
                onClicked: sddm.login(userInput.text, passwordInput.text, selectedSession)
                contentItem: Text {
                    text: parent.text
                    color: "#FFFFFF"
                    font.family: config.font || "Inter"
                    font.pixelSize: 14
                    font.weight: Font.DemiBold
                    horizontalAlignment: Text.AlignHCenter
                    verticalAlignment: Text.AlignVCenter
                }
                background: Rectangle {
                    radius: 10
                    color: parent.hovered ? "#F26B3A" : "#E85D2A"
                }
            }

            Text {
                Layout.alignment: Qt.AlignHCenter
                visible: errorMessage.length > 0
                text: errorMessage
                color: "#EF4444"
                font.pixelSize: 12
            }
        }
    }

    // Bottom Power Controls
    RowLayout {
        anchors.bottom: parent.bottom
        anchors.bottomMargin: 36
        anchors.horizontalCenter: parent.horizontalCenter
        spacing: 14

        Button {
            text: "Reboot"
            visible: sddm.canReboot
            onClicked: sddm.reboot()
            contentItem: Text {
                text: parent.text
                color: "#CBD5E1"
                font.pixelSize: 13
                horizontalAlignment: Text.AlignHCenter
                verticalAlignment: Text.AlignVCenter
            }
            background: Rectangle {
                implicitWidth: 110
                implicitHeight: 36
                radius: 10
                color: parent.hovered ? "#283145" : "#CC161B26"
                border.width: 1
                border.color: "#2A3347"
            }
        }

        Button {
            text: "Power Off"
            visible: sddm.canPowerOff
            onClicked: sddm.powerOff()
            contentItem: Text {
                text: parent.text
                color: "#FCA5A5"
                font.pixelSize: 13
                horizontalAlignment: Text.AlignHCenter
                verticalAlignment: Text.AlignVCenter
            }
            background: Rectangle {
                implicitWidth: 110
                implicitHeight: 36
                radius: 10
                color: parent.hovered ? "#3B1D24" : "#CC161B26"
                border.width: 1
                border.color: "#4B232B"
            }
        }
    }

    Connections {
        target: sddm
        function onLoginFailed() {
            errorMessage = "Authentication failed. Check username or password."
            passwordInput.text = ""
            passwordInput.forceActiveFocus()
        }
        function onLoginSucceeded() {
            errorMessage = ""
        }
    }
}
