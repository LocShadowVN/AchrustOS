// SPDX-License-Identifier: GPL-3.0-only
// AchrustOS Default KDE Plasma 6 Desktop Layout:
// - Sleek top floating status bar (Kickoff, Global Menu, Clock, System Tray)
// - Floating centered bottom dock (Dolphin, Alacritty, Achrust Control, Achrust Updater, Settings)
// - Default AchrustObsidian 4K vector wallpaper

var topPanel = new Panel("org.kde.panel");
topPanel.location = "top";
topPanel.height = 34;
topPanel.floating = true;
topPanel.hiding = "none";

var kickoff = topPanel.addWidget("org.kde.plasma.kickoff");
kickoff.currentConfigGroup = ["General"];
kickoff.writeConfig("icon", "start-here-kde-symbolic");
kickoff.writeConfig("alphaSort", true);

topPanel.addWidget("org.kde.plasma.appmenu");
topPanel.addWidget("org.kde.plasma.panelspacer");

var clock = topPanel.addWidget("org.kde.plasma.digitalclock");
clock.currentConfigGroup = ["Appearance"];
clock.writeConfig("showDate", true);
clock.writeConfig("dateDisplayFormat", "BesideTime");
clock.writeConfig("use24hFormat", 2);

topPanel.addWidget("org.kde.plasma.panelspacer");

var tray = topPanel.addWidget("org.kde.plasma.systemtray");
tray.currentConfigGroup = ["General"];
tray.writeConfig("scaleIconsToFit", true);

// Bottom Floating Dock
var dock = new Panel("org.kde.panel");
dock.location = "bottom";
dock.height = 52;
dock.floating = true;
dock.alignment = "center";
dock.lengthMode = "fit";
dock.hiding = "dodgewindows";

var tasks = dock.addWidget("org.kde.plasma.icontasks");
tasks.currentConfigGroup = ["General"];
tasks.writeConfig("launchers", [
    "applications:org.kde.dolphin.desktop",
    "applications:Alacritty.desktop",
    "applications:achrust-control.desktop",
    "applications:achrust-updater.desktop",
    "applications:systemsettings.desktop"
]);
tasks.writeConfig("iconSpacing", 1);

// Apply AchrustObsidian 4K wallpaper to all screens
var allDesktops = desktops();
for (var i = 0; i < allDesktops.length; i++) {
    var d = allDesktops[i];
    d.wallpaperPlugin = "org.kde.image";
    d.currentConfigGroup = ["Wallpaper", "org.kde.image", "General"];
    d.writeConfig("Image", "file:///usr/share/wallpapers/AchrustObsidian/contents/images/3840x2160.svg");
    d.writeConfig("FillMode", 2);
}
