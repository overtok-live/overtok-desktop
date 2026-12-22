// A stand-in for LIVE Studio: the same hidden windows (its options), for two Links.
const { app, BrowserWindow, screen } = require("electron");
const fs = require("fs");
const path = require("path");
const log = (line) => fs.appendFileSync(path.join(__dirname, "sizes.log"), `${line}\n`);
const open = (id, width, height) => {
  const win = new BrowserWindow({
    show: false, resizable: true, hasShadow: false, autoHideMenuBar: true, maximizable: false,
    frame: false, x: 0, y: 0, width, height, maxWidth: 16384, maxHeight: 16384, transparent: true,
    useContentSize: true, enableLargerThanScreen: true, skipTaskbar: true,
    webPreferences: { zoomFactor: 1, nodeIntegration: false, contextIsolation: true, sandbox: true },
  });
  win.loadFile(path.join(__dirname, "page.html"), { query: { winName: `browser_${id}` } });
  return win;
};
app.whenReady().then(() => {
  const { size, workAreaSize, scaleFactor } = screen.getPrimaryDisplay();
  log(`screen ${size.width}x${size.height} work ${workAreaSize.width}x${workAreaSize.height} scale ${scaleFactor}`);
  const wins = { cut: open("cut", 1080, 1920), typed: open("typed", 540, 960), own: open("own", 1080, 1920) };
  const sizes = async (when) => {
    for (const [name, win] of Object.entries(wins)) {
      const page = await win.webContents.executeJavaScript("innerWidth + 'x' + innerHeight");
      log(`${when} ${name}: window ${win.getContentSize().join("x")} page ${page} title "${win.getTitle()}"`);
    }
  };
  setTimeout(async () => {
    await sizes("opened");
    await wins.cut.webContents.executeJavaScript("window.resizeTo(1080, 1920)", true);
    wins.own.setMaximumSize(16384, 16384); wins.own.setSize(1080, 1920);
    setTimeout(async () => { await sizes("after the page's own resizeTo"); setInterval(() => sizes("now"), 2000); }, 1000);
  }, 3000);
});
