// A stand-in for LIVE Studio: its Links from its file, in the same hidden windows it opens.
const { app, BrowserWindow, screen } = require("electron");
const fs = require("fs");
const path = require("path");
const log = (line) => fs.appendFileSync(path.join(__dirname, "sizes.log"), `${line}\n`);
const file = path.join(process.env.APPDATA, "TikTok LIVE Studio/TTStore/services.json");
app.whenReady().then(() => {
  const { bounds: b, workAreaSize: room, scaleFactor } = screen.getPrimaryDisplay();
  log(`work ${room.width}x${room.height} scale ${scaleFactor}`);
  const scenes = JSON.parse(fs.readFileSync(file, "utf8")).SourceService.state.sceneSource;
  const wins = Object.values(scenes).flatMap((scene) => Object.values(scene.data)).map(({ id, payload }) => {
    const { cx: width, cy: height } = payload;
    const win = new BrowserWindow({
      show: false, resizable: true, hasShadow: false, autoHideMenuBar: true, maximizable: false, frame: false,
      alwaysOnTop: true, x: b.x + Math.floor((b.width - width) / 2), y: b.y + Math.floor((b.height - height) / 2),
      width, height, maxWidth: 8192, maxHeight: 8192, transparent: true, useContentSize: true,
      enableLargerThanScreen: true, skipTaskbar: true,
      webPreferences: { zoomFactor: 1, nodeIntegration: false, contextIsolation: true, sandbox: true },
    });
    win.loadFile(path.join(__dirname, "page.html"), { query: { winName: `browser_${id}` } });
    return [id, payload, win];
  });
  setTimeout(async () => {
    for (const [id, { url, cx, cy }, win] of wins) {
      const page = await win.webContents.executeJavaScript("innerWidth + 'x' + innerHeight");
      log(`${id}: ${url} asked ${cx}x${cy} got ${page} ${page === `${cx}x${cy}` ? "WHOLE" : "CUT"}`);
    }
    if (!process.argv.includes("stay")) app.quit();
  }, 3000);
});
