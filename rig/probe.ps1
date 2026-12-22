Add-Type @"
using System; using System.Text; using System.Runtime.InteropServices; using System.Collections.Generic; using System.Threading;
public class P {
  public struct R { public int l,t,r,b; }
  public delegate bool E(IntPtr h, IntPtr p);
  [DllImport("user32.dll")] static extern bool EnumWindows(E e, IntPtr p);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetWindowTextW(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassNameW(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr h, out R r);
  [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out R r);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll", EntryPoint="GetWindowLongPtrW")] static extern IntPtr GetLong(IntPtr h, int i);
  [DllImport("user32.dll", SetLastError=true)] static extern bool SetWindowPos(IntPtr h, IntPtr a, int x, int y, int w, int k, uint f);
  [DllImport("kernel32.dll", SetLastError=true)] static extern IntPtr OpenProcess(uint a, bool i, uint pid);
  static string Size(IntPtr h){ R c,o; GetClientRect(h,out c); GetWindowRect(h,out o); return "client "+(c.r-c.l)+"x"+(c.b-c.t)+" outer "+o.l+","+o.t+" "+(o.r-o.l)+"x"+(o.b-o.t); }
  public static void Run() {
    var ours = new List<IntPtr>();
    EnumWindows((h,p)=>{ var c=new StringBuilder(99); GetClassNameW(h,c,99); var t=new StringBuilder(200); GetWindowTextW(h,t,200); uint pid; GetWindowThreadProcessId(h,out pid);
      string name=""; try{ name=System.Diagnostics.Process.GetProcessById((int)pid).ProcessName; }catch{}
      if(name.Contains("LIVE Studio")) { Console.WriteLine("PROBE "+h+" class="+c+" title='"+t+"' visible="+IsWindowVisible(h)+" style="+GetLong(h,-16).ToString("x")+" ex="+GetLong(h,-20).ToString("x")+" "+Size(h)); if(t.ToString().Contains("browser_cut")) ours.Add(h);} return true; }, IntPtr.Zero);
    Console.WriteLine("PROBE titled windows: "+ours.Count);
    foreach(var h in ours) foreach(uint f in new uint[]{0x4616, 0x0616}) {
      uint q; GetWindowThreadProcessId(h,out q); IntPtr o=OpenProcess(0x1000,false,q); Console.WriteLine("PROBE open process ok="+(o!=IntPtr.Zero)+" err="+Marshal.GetLastWin32Error());
      bool ok=SetWindowPos(h,IntPtr.Zero,0,0,1080,1920,f); int e=Marshal.GetLastWin32Error(); Thread.Sleep(1500);
      Console.WriteLine("PROBE flags "+f.ToString("x")+" ok="+ok+" err="+e+" -> "+Size(h)); }
  }
}
"@
"PROBE level: " + ((whoami /groups | Select-String "Mandatory Label") -replace "\s+", " ")
[P]::Run()
"PROBE path: '" + (Get-Process -Name 'TikTok LIVE Studio' | Select-Object -First 1).Path + "'"
if ($args[0] -eq "kill") { taskkill /IM "TikTok LIVE Studio.exe" 2>&1 | ForEach-Object { "PROBE kill: $_" } }
