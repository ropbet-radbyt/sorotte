using System;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Imaging;
using System.IO;
using System.Runtime.InteropServices;
using System.IO.Pipes;
using System.IO.MemoryMappedFiles;
using System.Text;
using System.Web.Script.Serialization;

// Dedicated client of the attached player's existing local IPC server.
// Never load a URL, replace a playlist entry or issue a transport command.
sealed class MpvSurface : IDisposable
{
    public const int MaxWidth = 1920, MaxHeight = 1080;
    public const int Capacity = MaxWidth * MaxHeight * 4;
    readonly JavaScriptSerializer json = new JavaScriptSerializer();
    readonly NamedPipeClientStream pipe;
    readonly StreamReader input;
    readonly StreamWriter output;
    readonly FileStream frame;
    readonly MemoryMappedViewAccessor imageView;
    [DllImport("kernel32.dll", EntryPoint = "RtlMoveMemory")]
    static extern void CopyMemory(IntPtr destination, IntPtr source, UIntPtr length);
    int width, height, sourceWidth, sourceHeight;
    bool keepAspect, pendingRestore;
    public bool Minimized { get; private set; }
    bool canQueryMinimized = true;
    double volume;
    long refresh;
    bool showing, toggleStats, bound;
    string rendered;
    public volatile string Stats = "";
    public bool TakeStatsToggle()
    {
        bool toggle = toggleStats;
        toggleStats = false;
        return toggle;
    }

    public MpvSurface(string endpoint)
    {
        const string prefix = @"\\.\pipe\";
        if (!endpoint.StartsWith(prefix, StringComparison.OrdinalIgnoreCase))
            throw new ArgumentException("Expected local mpv IPC");
        pipe = new NamedPipeClientStream(".", endpoint.Substring(prefix.Length), PipeDirection.InOut);
        pipe.Connect(2000);
        input = new StreamReader(pipe);
        output = new StreamWriter(pipe, new UTF8Encoding(false)) { AutoFlush = true };
        // mpv reads BGRA from a file synchronously. Reuse a single private
        // temporary frame, deleted by Windows even on forced helper exit.
        string path = Path.Combine(Path.GetTempPath(), Path.GetRandomFileName());
        frame = new FileStream(path, FileMode.CreateNew, FileAccess.ReadWrite,
            FileShare.ReadWrite | FileShare.Delete, 4096, FileOptions.DeleteOnClose);
        File.SetAttributes(path, FileAttributes.Temporary);
        frame.Write(new byte[] { 0, 0, 0, 255 }, 0, 4);
        frame.Flush();
        // Share the file cache with mpv. The first pixel is the matte, then
        // one fixed-size video slot, followed by the separate stats bitmap.
        using (var map = MemoryMappedFile.CreateFromFile(frame, null, Capacity + 4,
            MemoryMappedFileAccess.ReadWrite, HandleInheritability.None, true))
            imageView = map.CreateViewAccessor(0, Capacity + 4, MemoryMappedFileAccess.Write);
    }

    object Command(params object[] command)
    {
        output.WriteLine(json.Serialize(new { command = command, request_id = 1 }));
        for (;;)
        {
            var line = input.ReadLine();
            if (line == null) throw new EndOfStreamException();
            var reply = json.Deserialize<Dictionary<string, object>>(line);
            if (!reply.ContainsKey("request_id"))
            {
                object args;
                if (reply.TryGetValue("args", out args) && (args as System.Collections.IList) != null)
                {
                    var values = (System.Collections.IList)args;
                    if (values.Count == 1 && "sorotte-cast-stats".Equals(values[0])) toggleStats = !toggleStats;
                }
                continue;
            }
            if ((string)reply["error"] != "success") throw new IOException("mpv rejected cast display");
            return reply["data"];
        }
    }

    public double Draw(IntPtr pixels, int w, int h, bool preserve)
    {
        if (w <= 0 || h <= 0 || w > MaxWidth || h > MaxHeight) throw new ArgumentException();
        if (pixels == IntPtr.Zero) throw new ArgumentException();
        // Both mappings stay alive until Draw returns. Neither side reuses
        // the slot before mpv acknowledges the synchronous overlay command.
        CopyMemory(IntPtr.Add(imageView.SafeMemoryMappedViewHandle.DangerousGetHandle(), 4),
            pixels, new UIntPtr((uint)(w * h * 4)));
        GC.KeepAlive(imageView);
        sourceWidth = w;
        sourceHeight = h;
        return Present(true, preserve);
    }

    // Reuse the last frame when a static window stops producing capture events.
    public double Present(bool changed, bool preserve)
    {
        if (sourceWidth == 0) return volume;
        if (!showing || DateTime.UtcNow.Ticks >= refresh)
        {
            // Older or embedded mpv backends may not expose window state.
            if (canQueryMinimized) {
                try { Minimized = true.Equals(Command("get_property", "window-minimized")); }
                catch (IOException) { canQueryMinimized = Minimized = false; }
            }
            volume = (bool)Command("get_property", "mute") ? 0 :
                Math.Max(0, Math.Min(1, Convert.ToDouble(Command("get_property", "volume")) / 100));
            refresh = DateTime.UtcNow.AddMilliseconds(200).Ticks;
            // A minimized window may report a zero-size surface. Keep the
            // audio controls active and leave its last bitmap in place.
            if (Minimized) {
                pendingRestore = true;
                return volume;
            }
            changed |= pendingRestore;
            pendingRestore = false;
            var size = (Dictionary<string, object>)Command("get_property", "osd-dimensions");
            int newWidth = Convert.ToInt32(size["w"]), newHeight = Convert.ToInt32(size["h"]);
            if (newWidth <= 0 || newHeight <= 0) throw new IOException("mpv needs a video window");
            if (!showing || newWidth != width || newHeight != height)
            {
                if (!showing) {
                    try {
                        Command("define-section", "sorotte-cast", "Ctrl+i script-message sorotte-cast-stats", "default");
                        Command("enable-section", "sorotte-cast");
                        bound = true;
                    } catch (IOException) { /* The panel toggle also works without a key binding. */ }
                }
                width = newWidth;
                height = newHeight;
                Command("overlay-add", 60, 0, 0, frame.Name, 0, "bgra", 1, 1, 4, width, height);
                changed = true;
                showing = true;
            }
        }
        if (Minimized) return volume;
        UpdateStats();
        if (!changed && keepAspect == preserve) return volume;
        int w = sourceWidth, h = sourceHeight;
        int dw = width, dh = height;
        if (preserve) {
            double scale = Math.Min((double)width / w, (double)height / h);
            dw = Math.Max(1, (int)Math.Round(w * scale));
            dh = Math.Max(1, (int)Math.Round(h * scale));
        }
        keepAspect = preserve;
        Command("overlay-add", 61, (width - dw) / 2, (height - dh) / 2,
            frame.Name, 4, "bgra", w, h, w * 4, dw, dh);
        return volume;
    }

    // mpv bitmap overlays sit above its text OSD. Keep the diagnostics in a
    // separate, higher bitmap layer so they never enter the shared stream.
    void UpdateStats()
    {
        string text = Stats;
        if (String.IsNullOrEmpty(text))
        {
            if (rendered != null) Command("overlay-remove", 62);
            rendered = null;
            return;
        }
        text += "\nPlayer   " + width + " × " + height;
        if (text == rendered) return;
        const int w = 480;
        int h = 52 + text.Split('\n').Length * 21;
        using (var image = new Bitmap(w, h, PixelFormat.Format32bppPArgb))
        using (var graphics = Graphics.FromImage(image))
        using (var font = new Font("Consolas", 16, GraphicsUnit.Pixel))
        {
            graphics.Clear(Color.FromArgb(245, 11, 18, 30));
            graphics.DrawString("Playback stats", font, Brushes.Aquamarine, 14, 10);
            graphics.DrawString(text, font, Brushes.White, 14, 36);
            var data = image.LockBits(new Rectangle(0, 0, w, h), ImageLockMode.ReadOnly, image.PixelFormat);
            byte[] bytes = new byte[w * h * 4];
            try { Marshal.Copy(data.Scan0, bytes, 0, bytes.Length); }
            finally { image.UnlockBits(data); }
            frame.Position = Capacity + 4;
            frame.Write(bytes, 0, bytes.Length);
            frame.Flush();
        }
        double scale = Math.Min(Math.Max(1, height / 1080.0), Math.Min((width - 20.0) / w, (height - 20.0) / h));
        Command("overlay-add", 62, 10, 10, frame.Name, Capacity + 4, "bgra", w, h, w * 4,
            Math.Max(1, (int)(scale * w)), Math.Max(1, (int)(scale * h)));
        rendered = text;
    }

    public void Clear()
    {
        if (bound) {
            Command("disable-section", "sorotte-cast");
            Command("define-section", "sorotte-cast", "");
            bound = false;
        }
        if (!showing) return;
        if (rendered != null) Command("overlay-remove", 62);
        Command("overlay-remove", 61);
        Command("overlay-remove", 60);
        showing = false;
    }

    public void Dispose()
    {
        try { Clear(); } catch (IOException) { }
        pipe.Dispose();
        imageView.Dispose();
        frame.Dispose();
    }
}
