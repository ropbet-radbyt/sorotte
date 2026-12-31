using System;
using System.Collections.Generic;
using System.IO;
using System.IO.Pipes;
using System.Text;
using System.Web.Script.Serialization;

// Dedicated client of the attached player's existing local IPC server.
// Never load a URL, replace a playlist entry or issue a transport command.
sealed class MpvSurface : IDisposable
{
    public const int Capacity = 1280 * 720 * 4;
    readonly JavaScriptSerializer json = new JavaScriptSerializer();
    readonly NamedPipeClientStream pipe;
    readonly StreamReader input;
    readonly StreamWriter output;
    readonly FileStream frame;
    int width, height;
    double volume;
    long refresh;
    bool showing;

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
    }

    object Command(params object[] command)
    {
        output.WriteLine(json.Serialize(new { command = command, request_id = 1 }));
        for (;;)
        {
            var line = input.ReadLine();
            if (line == null) throw new EndOfStreamException();
            var reply = json.Deserialize<Dictionary<string, object>>(line);
            if (!reply.ContainsKey("request_id")) continue;
            if ((string)reply["error"] != "success") throw new IOException("mpv rejected cast display");
            return reply["data"];
        }
    }

    public double Draw(byte[] bytes, int w, int h)
    {
        if (w <= 0 || h <= 0 || w > 1280 || h > 720) throw new ArgumentException();
        frame.Position = 4;
        frame.Write(bytes, 0, w * h * 4);
        frame.Flush();
        if (!showing || DateTime.UtcNow.Ticks >= refresh)
        {
            var size = (Dictionary<string, object>)Command("get_property", "osd-dimensions");
            int newWidth = Convert.ToInt32(size["w"]), newHeight = Convert.ToInt32(size["h"]);
            if (newWidth <= 0 || newHeight <= 0) throw new IOException("mpv needs a video window");
            if (!showing || newWidth != width || newHeight != height)
            {
                width = newWidth;
                height = newHeight;
                Command("overlay-add", 60, 0, 0, frame.Name, 0, "bgra", 1, 1, 4, width, height);
                showing = true;
            }
            volume = (bool)Command("get_property", "mute") ? 0 :
                Math.Max(0, Math.Min(1, Convert.ToDouble(Command("get_property", "volume")) / 100));
            refresh = DateTime.UtcNow.AddMilliseconds(200).Ticks;
        }
        double scale = Math.Min((double)width / w, (double)height / h);
        int dw = Math.Max(1, (int)Math.Round(w * scale)), dh = Math.Max(1, (int)Math.Round(h * scale));
        Command("overlay-add", 61, (width - dw) / 2, (height - dh) / 2,
            frame.Name, 4, "bgra", w, h, w * 4, dw, dh);
        return volume;
    }

    public void Clear()
    {
        if (!showing) return;
        Command("overlay-remove", 61);
        Command("overlay-remove", 60);
        showing = false;
    }

    public void Dispose()
    {
        try { Clear(); } catch (IOException) { }
        pipe.Dispose();
        frame.Dispose();
    }
}
