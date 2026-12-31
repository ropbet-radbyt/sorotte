using System;
using System.Drawing;
using System.IO;
using System.Text;
using System.Threading.Tasks;
using System.Windows.Forms;
using Microsoft.Web.WebView2.Core;
using Microsoft.Web.WebView2.WinForms;

sealed class Host : Form
{
    const string Page = "https://cast.test/index.html";
    readonly WebView2 browser = new WebView2 { Dock = DockStyle.Fill };

    MpvSurface surface;
    CoreWebView2SharedBuffer buffer;
    readonly byte[] pixels = new byte[MpvSurface.Capacity];
    bool writing;
    protected override bool ShowWithoutActivation { get { return true; } }

    Host()
    {
        Text = "Sorotte · Room casting";
        ClientSize = new Size(800, 640);
        Controls.Add(browser);
        Shown += async (sender, args) =>
        {
            try { await Run(); }
            catch (Exception)
            {
                if (!IsDisposed) MessageBox.Show(this, "Unable to start casting. Check the attached mpv player, WebView2 runtime and casting files.", Text);
            }
            finally { Close(); }
        };
    }

    async Task Run()
    {
        var profile = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                                   "Sorotte", "Casting");
        var env = await CoreWebView2Environment.CreateAsync(null, profile);
        await browser.EnsureCoreWebView2Async(env);
        var core = browser.CoreWebView2;
        var assets = Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "ui");
        core.SetVirtualHostNameToFolderMapping("cast.test", assets, CoreWebView2HostResourceAccessKind.Deny);
        core.Settings.AreDevToolsEnabled = false;
        core.Settings.AreDefaultContextMenusEnabled = false;
        core.Settings.AreHostObjectsAllowed = false;
        core.Settings.AreBrowserAcceleratorKeysEnabled = false;
        core.NavigationStarting += (s, e) => { if (e.Uri != Page) e.Cancel = true; };
        core.NewWindowRequested += (s, e) => e.Handled = true;
        string endpoint = Environment.GetEnvironmentVariable("SOROTTE_CAST_MPV_PIPE");
        if (!String.IsNullOrEmpty(endpoint))
        {
            surface = await Task.Run(() => new MpvSurface(endpoint));
            buffer = env.CreateSharedBuffer(MpvSurface.Capacity);
            core.NavigationCompleted += (s, e) => {
                if (e.IsSuccess && core.Source == Page)
                    core.PostSharedBufferToScript(buffer, CoreWebView2SharedBufferAccess.ReadWrite, "{}");
            };
        }
        core.WebMessageReceived += async (s, e) =>
        {
            if (e.Source != Page) return;
            var message = e.TryGetWebMessageAsString();
            if (message == "hide") { if (surface != null) Hide(); return; }
            if (message == "show" && surface != null) { Show(); return; }
            if (message == "display-error") { DisplayFailed(); return; }
            if (message.StartsWith("frame:") && surface != null && !writing)
            {
                writing = true;
                try
                {
                    var parts = message.Split(':');
                    int w = Int32.Parse(parts[1]), h = Int32.Parse(parts[2]);
                    if (w <= 0 || w > 1280 || h <= 0 || h > 720) throw new InvalidDataException();
                    using (var data = buffer.OpenStream())
                    {
                        int length = w * h * 4;
                        if (data.Read(pixels, 0, length) != length) throw new EndOfStreamException();
                    }
                    double volume = await Task.Run(() => surface.Draw(pixels, w, h));
                    if (!IsDisposed)
                        core.PostWebMessageAsString("{\"mpvVolume\":" + volume.ToString(System.Globalization.CultureInfo.InvariantCulture) + "}");
                }
                catch (Exception) { if (!IsDisposed) DisplayFailed(); }
                finally { writing = false; }
                return;
            }
            if (message == "close") { Close(); return; }
            if (message.IndexOfAny(new char[] { '\r', '\n' }) >= 0) return;
            try { Console.WriteLine(message); }
            catch (IOException) { Close(); }
        };
        core.Navigate(Page);
        while (!IsDisposed)
        {
            string line = await Task.Run(() => Console.ReadLine());
            if (line == null || IsDisposed) return;
            if (line == "show" && surface != null) Show();
            else core.PostWebMessageAsString(line);
        }
    }

    void DisplayFailed()
    {
        Close();
        MessageBox.Show("The cast ended. Check that your attached mpv window is open and supports overlays.", "Sorotte");
    }

    protected override void OnFormClosed(FormClosedEventArgs e)
    {
        if (surface != null && !writing) surface.Dispose();
        if (buffer != null) buffer.Dispose();
        base.OnFormClosed(e);
    }

    [STAThread]
    static void Main()
    {
        // WinExe inherits redirected pipes without an attached console.
        var utf8 = new UTF8Encoding(false);
        Console.SetIn(new StreamReader(Console.OpenStandardInput(), utf8));
        Console.SetOut(new StreamWriter(Console.OpenStandardOutput(), utf8) { AutoFlush = true });
        Application.EnableVisualStyles();
        Application.Run(new Host());
    }
}
