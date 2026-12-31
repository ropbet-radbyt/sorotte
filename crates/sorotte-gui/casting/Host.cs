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
    bool writing;
    readonly ulong watchId;
    bool Viewer { get { return watchId != 0; } }
    WindowAudio audio;
    int queuedAudio;
    void StartAudio(string request)
    {
        if (audio != null) audio.Stop();
        audio = null;
        if (request == "stop") return;
        long handle;
        if (!Int64.TryParse(request, out handle) || handle == 0) return;
        var source = audio = new WindowAudio();
        Action<string> deliver = chunk =>
        {
            if (IsDisposed) return;
            if (System.Threading.Interlocked.Increment(ref queuedAudio) > 8 && chunk.Length > 8)
            {
                System.Threading.Interlocked.Decrement(ref queuedAudio);
                return;
            }
            BeginInvoke(new Action(() => {
                System.Threading.Interlocked.Decrement(ref queuedAudio);
                if (source == audio && !IsDisposed)
                    browser.CoreWebView2.PostWebMessageAsString("audio:" + chunk);
            }));
        };
        Task.Run(() => {
            try { source.Run(new IntPtr(handle), deliver); }
            catch (Exception) { if (!IsDisposed) deliver("error"); }
        });
    }
    protected override bool ShowWithoutActivation { get { return true; } }

    Host()
    {
        Text = "Sorotte · Room casting";
        ClientSize = new Size(800, 640);
        Controls.Add(browser);
        UInt64.TryParse(Environment.GetEnvironmentVariable("SOROTTE_CAST_WATCH"), out watchId);
        if (Viewer) ShowInTaskbar = false;
    }

    // Viewer startup must never show the control window, even briefly. Use
    // an existing handle on the UI thread instead of waiting for Form.Shown.
    async void Start()
    {
        try { await Run(); }
        catch (Exception) {
            if (!IsDisposed) Fail("Unable to start casting. Check the attached mpv player, WebView2 runtime and casting files.");
        }
        finally { if (!IsDisposed) Close(); }
    }

    void Fail(string reason)
    {
        if (Viewer) {
            try { Console.WriteLine("viewer-error:" + reason.Replace('\r',' ').Replace('\n',' ')); }
            catch (IOException) { }
        } else {
            MessageBox.Show(reason, "Sorotte");
        }
        Close();
    }

    async Task Run()
    {
        var profile = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                                   "Sorotte", "Casting");
        // The user chose Watch in the native roster. That gesture does
        // not transfer to the new, navigation-locked WebView2 instance.
        var options = new CoreWebView2EnvironmentOptions();
        options.AdditionalBrowserArguments = "--autoplay-policy=no-user-gesture-required";
        var env = await CoreWebView2Environment.CreateAsync(null, profile, options);
        await browser.EnsureCoreWebView2Async(env);
        var core = browser.CoreWebView2;
        core.ProcessFailed += (s, e) => {
            if (e.ProcessFailedKind != CoreWebView2ProcessFailedKind.RenderProcessExited || IsDisposed) return;
            BeginInvoke(new Action(() => {
                if (IsDisposed) return;
                Fail("The casting renderer stopped. Reopen Cast and try H.264 or update WebView2.");
            }));
        };
        var assets = Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "ui");
        core.SetVirtualHostNameToFolderMapping("cast.test", assets, CoreWebView2HostResourceAccessKind.Deny);
        core.Settings.AreDevToolsEnabled = false;
        core.Settings.AreDefaultContextMenusEnabled = false;
        core.Settings.AreHostObjectsAllowed = false;
        core.Settings.AreBrowserAcceleratorKeysEnabled = false;
        core.NavigationStarting += (s, e) => { if (e.Uri != Page) e.Cancel = true; };
        core.NewWindowRequested += (s, e) => e.Handled = true;
        string endpoint = Environment.GetEnvironmentVariable("SOROTTE_CAST_MPV_PIPE");
        if (Viewer && String.IsNullOrEmpty(endpoint)) throw new IOException("Missing mpv connection");
        if (!String.IsNullOrEmpty(endpoint))
        {
            surface = await Task.Run(() => new MpvSurface(endpoint));
            buffer = env.CreateSharedBuffer(MpvSurface.Capacity);
            core.NavigationCompleted += (s, e) => {
                if (!e.IsSuccess) { Fail("Cannot open the casting helper. Check the installed casting files."); return; }
                if (core.Source == Page)
                    core.PostSharedBufferToScript(buffer, CoreWebView2SharedBufferAccess.ReadWrite, "{}");
            };
        }
        core.WebMessageReceived += async (s, e) =>
        {
            if (e.Source != Page) return;
            var message = e.TryGetWebMessageAsString();
            if (message.StartsWith("audio:", StringComparison.Ordinal)) { StartAudio(message.Substring(6)); return; }
            if (message.StartsWith("stats:", StringComparison.Ordinal) && surface != null)
            {
                if (message.Length <= 1024) surface.Stats = message.Substring(6);
                return;
            }
            if (message == "hide") { if (surface != null) Hide(); return; }
            if (message == "show" && !Viewer && surface != null) { Show(); return; }
            if (message == "display-error") { DisplayFailed(); return; }
            if (message.StartsWith("connection-error:", StringComparison.Ordinal))
            {
                Fail(message.Substring("connection-error:".Length));
                return;
            }
            bool redraw = message.StartsWith("redraw:", StringComparison.Ordinal);
            if ((message.StartsWith("frame:", StringComparison.Ordinal) || redraw) && surface != null && !writing)
            {
                writing = true;
                try
                {
                    var parts = message.Split(':');
                    bool preserve = parts[parts.Length - 1] == "keep";
                    double volume;
                    if (redraw) volume = await Task.Run(() => surface.Present(false, preserve));
                    else
                    {
                        int w = Int32.Parse(parts[1]), h = Int32.Parse(parts[2]);
                        if (w <= 0 || w > MpvSurface.MaxWidth || h <= 0 || h > MpvSurface.MaxHeight) throw new InvalidDataException();
                        // Access the WebView2 object on its UI thread. The buffer
                        // is disposed only after the in-flight write finishes.
                        var pixels = buffer.Buffer;
                        volume = await Task.Run(() => surface.Draw(pixels, w, h, preserve));
                    }
                    if (!IsDisposed)
                        core.PostWebMessageAsString((surface.TakeStatsToggle() ? "{\"toggleStats\":true,\"mpvVolume\":" : "{\"mpvVolume\":") + volume.ToString(System.Globalization.CultureInfo.InvariantCulture) +
                            (surface.Minimized ? ",\"minimized\":true}" : "}"));
                }
                catch (Exception) { if (!IsDisposed) DisplayFailed(); }
                finally {
                    writing = false;
                    if (IsDisposed) { surface.Dispose(); buffer.Dispose(); }
                }
                return;
            }
            if (message == "close") { Close(); return; }
            if (message.IndexOfAny(new char[] { '\r', '\n' }) >= 0) return;
            try { Console.WriteLine(message); }
            catch (IOException) { Close(); }
        };
        var preferences = Environment.GetEnvironmentVariable("SOROTTE_CAST_DEFAULTS");
        if (!String.IsNullOrEmpty(preferences)) {
            // Encode as data. Never interpolate a settings value into script.
            var encoded = Convert.ToBase64String(Encoding.UTF8.GetBytes(preferences));
            await core.AddScriptToExecuteOnDocumentCreatedAsync("window.castDefaults=JSON.parse(atob('" + encoded + "'));");
        }
        if (Viewer)
            await core.AddScriptToExecuteOnDocumentCreatedAsync("window.watchCastId=" + watchId.ToString(System.Globalization.CultureInfo.InvariantCulture));
        core.Navigate(Page);
        while (!IsDisposed)
        {
            string line = await Task.Run(() => Console.ReadLine());
            if (line == null || IsDisposed) return;
            if (line == "show") { if (!Viewer && surface != null) Show(); }
            else core.PostWebMessageAsString(line);
        }
    }

    void DisplayFailed()
    {
        Fail("The cast ended. Check that your attached mpv window is open and supports overlays.");
    }

    protected override void OnFormClosed(FormClosedEventArgs e)
    {
        StartAudio("stop");
        if (surface != null && !writing) surface.Dispose();
        if (buffer != null && !writing) buffer.Dispose();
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
        using (var host = new Host()) {
            host.FormClosed += (sender, args) => Application.ExitThread();
            if (!host.Viewer) host.Show();
            // Create the native handles without activating a hidden viewer.
            var handle = host.Handle;
            var browserHandle = host.browser.Handle;
            host.BeginInvoke(new Action(host.Start));
            Application.Run();
        }
    }
}
