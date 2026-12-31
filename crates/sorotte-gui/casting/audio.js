// Stereo PCM, 48 kHz. Keep one small jitter buffer. Excess latency is
// discarded instead of growing the queue after a UI thread stall.
class WindowAudio extends AudioWorkletProcessor {
    constructor() {
        super();
        this.buffer = new Float32Array(48000 * 2 / 5);
        this.read = this.write = 0;
        this.playing = false;
        this.port.onmessage = ({ data }) => {
            for (const sample of data) this.buffer[this.write++ % this.buffer.length] = sample / 32768;
            this.read = Math.max(this.read, this.write - this.buffer.length);
        };
    }
    process(inputs, [[left, right]]) {
        if (this.write - this.read >= 4800) this.playing = true;
        if (!this.playing) return true;
        for (let i = 0; i < left.length; i++) {
            if (this.read === this.write) {
                this.playing = false;
                break;
            }
            left[i] = this.buffer[this.read++ % this.buffer.length];
            right[i] = this.buffer[this.read++ % this.buffer.length];
        }
        return true;
    }
}
registerProcessor("window-audio", WindowAudio);
