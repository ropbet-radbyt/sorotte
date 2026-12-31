using System;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Threading;

// Use only the process owning the selected window and its descendants.
// Walking parent PIDs can loop after Windows reuses a PID. Never fall
// back to the default endpoint (system audio) or to a microphone.
public sealed class WindowAudio
{
    [DllImport("user32.dll")]
    static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);

    [DllImport("Mmdevapi.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    static extern int ActivateAudioInterfaceAsync(string device, ref Guid iid, ref Variant args,
        ICompletion completion, out IOperation operation);

    // x64 PROPVARIANT with a VT_BLOB of AUDIOCLIENT_ACTIVATION_PARAMS.
    [StructLayout(LayoutKind.Explicit, Size = 24)]
    struct Variant
    {
        [FieldOffset(0)] public ushort type;
        [FieldOffset(8)] public int length;
        [FieldOffset(16)] public IntPtr data;
    }

    [StructLayout(LayoutKind.Sequential, Pack = 2)]
    struct Format
    {
        public ushort encoding, channels;
        public uint rate, bytesPerSecond;
        public ushort alignment, bits, extra;
    }

    [ComImport, Guid("1CB9AD4C-DBFA-4C32-B178-C2F568A703B2"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    interface IClient
    {
        void Initialize(int mode, uint flags, long duration, long period, ref Format format, IntPtr session);
        void GetBufferSize(out uint size);
        void GetStreamLatency(out long latency);
        void GetCurrentPadding(out uint frames);
        void IsFormatSupported(int mode, IntPtr format, IntPtr closest);
        void GetMixFormat(out IntPtr format);
        void GetDevicePeriod(out long normal, out long minimum);
        void Start();
        void Stop();
        void Reset();
        void SetEventHandle(IntPtr handle);
        void GetService(ref Guid iid, [MarshalAs(UnmanagedType.IUnknown)] out object service);
    }

    [ComImport, Guid("C8ADBD64-E71E-48A0-A4DE-185C395CD317"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    interface ICapture
    {
        void GetBuffer(out IntPtr data, out uint frames, out uint flags, IntPtr position, IntPtr time);
        void ReleaseBuffer(uint frames);
        void GetNextPacketSize(out uint frames);
    }

    [ComImport, Guid("72A22D78-CDE4-431D-B8CC-843A71199B6D"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    public interface IOperation
    {
        void GetActivateResult(out int result, [MarshalAs(UnmanagedType.IUnknown)] out object client);
    }

    [ComVisible(true), Guid("41D949AB-9862-444A-80F6-C261334DA5EB"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    public interface ICompletion { void ActivateCompleted(IOperation operation); }

    [ComVisible(true), Guid("94EA2B94-E9CC-49E0-C0FF-EE64CA8F5B90"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    public interface IAgileObject { }

    [ComVisible(true), ClassInterface(ClassInterfaceType.None)]
    public sealed class Completion : ICompletion, IAgileObject
    {
        internal readonly ManualResetEventSlim ready = new ManualResetEventSlim();
        public void ActivateCompleted(IOperation operation) { ready.Set(); }
    }

    static IClient Activate(uint process)
    {
        int[] args = { 1, checked((int)process), 0 }; // PROCESS_LOOPBACK, INCLUDE_TARGET_PROCESS_TREE
        var pin = GCHandle.Alloc(args, GCHandleType.Pinned);
        try
        {
            var variant = new Variant { type = 65, length = 12, data = pin.AddrOfPinnedObject() };
            var iid = typeof(IClient).GUID;
            var done = new Completion();
            IOperation operation;
            Marshal.ThrowExceptionForHR(ActivateAudioInterfaceAsync(@"VAD\Process_Loopback",
                ref iid, ref variant, done, out operation));
            if (!done.ready.Wait(5000)) throw new TimeoutException();
            object client;
            int result;
            operation.GetActivateResult(out result, out client);
            Marshal.ThrowExceptionForHR(result);
            return (IClient)client;
        }
        finally { pin.Free(); }
    }

    volatile bool stopped;
    public void Stop() { stopped = true; }

    public void Run(IntPtr window, Action<string> send)
    {
        uint pid;
        if (GetWindowThreadProcessId(window, out pid) == 0 || pid == 0) throw new InvalidOperationException();
        using (var owner = Process.GetProcessById(checked((int)pid)))
        {
            var client = Activate(pid);
            try
            {
                var format = new Format { encoding = 1, channels = 2, rate = 48000,
                    bytesPerSecond = 192000, alignment = 4, bits = 16 };
                // Shared mode, loopback and PCM conversion.
                client.Initialize(0, 0x80020000, 2000000, 0, ref format, IntPtr.Zero);
                var iid = typeof(ICapture).GUID;
                object service;
                client.GetService(ref iid, out service);
                try
                {
                    var capture = (ICapture)service;
                    client.Start();
                    var bytes = new byte[48000];
                    send("ready");
                    while (!stopped)
                    {
                        uint current;
                        if (owner.HasExited || GetWindowThreadProcessId(window, out current) == 0 || current != pid)
                            throw new InvalidOperationException();
                        int used = 0;
                        uint frames;
                        capture.GetNextPacketSize(out frames);
                        while (frames > 0 && frames <= (bytes.Length - used) / 4)
                        {
                            IntPtr data;
                            uint flags;
                            capture.GetBuffer(out data, out frames, out flags, IntPtr.Zero, IntPtr.Zero);
                            try
                            {
                                int size = checked((int)frames * 4);
                                if ((flags & 2) != 0) Array.Clear(bytes, used, size);
                                else Marshal.Copy(data, bytes, used, size);
                                used += size;
                            }
                            finally { capture.ReleaseBuffer(frames); }
                            capture.GetNextPacketSize(out frames);
                        }
                        if (used > 0) send(Convert.ToBase64String(bytes, 0, used));
                        Thread.Sleep(15);
                    }
                    client.Stop();
                }
                finally { Marshal.ReleaseComObject(service); }
            }
            finally { Marshal.ReleaseComObject(client); }
        }
    }
}
