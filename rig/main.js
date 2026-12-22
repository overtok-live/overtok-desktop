// A stand-in for LIVE Studio: the same hidden windows (its options and place on the screen).
const { app, BrowserWindow, screen } = require("electron");
const fs = require("fs");
const path = require("path");
const log = (line) => fs.appendFileSync(path.join(__dirname, "sizes.log"), `${line}\n`);
const open = (display, id, width, height) => {
  const b = display.bounds;
  const win = new BrowserWindow({
    show: false, resizable: true, hasShadow: false, autoHideMenuBar: true, maximizable: false,
    frame: false, alwaysOnTop: true, x: b.x + Math.floor((b.width - width) / 2), y: b.y + Math.floor((b.height - height) / 2),
    width, height, maxWidth: 8192, maxHeight: 8192, transparent: true,
    useContentSize: true, enableLargerThanScreen: true, skipTaskbar: true,
    webPreferences: { zoomFactor: 1, nodeIntegration: false, contextIsolation: true, sandbox: true },
  });
  win.loadFile(path.join(__dirname, "page.html"), { query: { winName: `browser_${id}` } });
  return win;
};
const fit = (room, w, h) => {
  const k = Math.min(1, room.width / w, room.height / h);
  return [Math.floor((w * k) / 2) * 2, Math.floor((h * k) / 2) * 2];
};
app.whenReady().then(() => {
  const display = screen.getPrimaryDisplay();
  const { size, workAreaSize: room, scaleFactor } = display;
  log(`screen ${size.width}x${size.height} work ${room.width}x${room.height} scale ${scaleFactor}`);
  const asked = { today: [1080, 1920], sideways: fit(room, 1920, 1080), full: [1920, 1080] };
  const wins = Object.entries(asked).map(([name, [w, h]]) => [name, w, h, open(display, name, w, h)]);
  setTimeout(async () => {
    for (const [name, w, h, win] of wins) {
      const page = await win.webContents.executeJavaScript("innerWidth + 'x' + innerHeight");
      log(`${name}: asked ${w}x${h} page ${page} ${page === `${w}x${h}` ? "WHOLE" : "CUT"}`);
    }
    app.quit();
  }, 3000);
});
