/* IPC channel between the engine host and melon.exe.
 *
 * Transport: one TCP connection to 127.0.0.1:<port>, opened by the engine.
 * melon.exe listens on an ephemeral loopback port, accepts exactly one
 * connection, requires the one-time token in the first frame and then closes
 * its listener.
 *
 * Framing: [u32 little-endian payload length][UTF-8 JSON object]. Frames
 * larger than MAX_FRAME are a protocol violation and close the channel.
 *
 * All I/O is asynchronous on the main thread: reads arrive through an
 * nsIInputStreamPump, writes go through a queue drained with asyncWait, so a
 * slow reader on the other side can never block Gecko's main thread. */

const MAX_FRAME = 16 * 1024 * 1024;

export class IpcChannel {
  #transport = null;
  #input = null;
  #binInput = null;
  #output = null;
  #pending = []; // binary strings waiting to be written
  #pendingOffset = 0;
  #waitingForWrite = false;
  #buffer = new Uint8Array(0);
  #closed = false;
  #encoder = new TextEncoder();
  #decoder = new TextDecoder("utf-8", { fatal: true });

  /**
   * @param {number} port loopback port melon.exe listens on
   * @param {(msg: object) => void} onMessage
   * @param {(reason: string) => void} onClose
   */
  constructor(port, onMessage, onClose) {
    this.onMessage = onMessage;
    this.onClose = onClose;

    const sts = Cc["@mozilla.org/network/socket-transport-service;1"].getService(
      Ci.nsISocketTransportService
    );
    this.#transport = sts.createTransport([], "127.0.0.1", port, null, null);
    // Loopback only; never resolve through a proxy or DNS.
    this.#transport.setTimeout(Ci.nsISocketTransport.TIMEOUT_CONNECT, 10);

    this.#output = this.#transport
      .openOutputStream(0, 0, 0)
      .QueryInterface(Ci.nsIAsyncOutputStream);
    this.#input = this.#transport.openInputStream(0, 0, 0);
    this.#binInput = Cc["@mozilla.org/binaryinputstream;1"].createInstance(
      Ci.nsIBinaryInputStream
    );
    this.#binInput.setInputStream(this.#input);

    const pump = Cc["@mozilla.org/network/input-stream-pump;1"].createInstance(
      Ci.nsIInputStreamPump
    );
    pump.init(this.#input, 0, 0, false);
    pump.asyncRead(this);
  }

  get closed() {
    return this.#closed;
  }

  /** Queues one message; returns false if the channel is closed. */
  send(message) {
    if (this.#closed) {
      return false;
    }
    const payload = this.#encoder.encode(JSON.stringify(message));
    if (payload.length > MAX_FRAME) {
      console.error("melon-engine: dropping oversized IPC frame", message.t);
      return false;
    }
    const frame = new Uint8Array(4 + payload.length);
    new DataView(frame.buffer).setUint32(0, payload.length, true);
    frame.set(payload, 4);
    this.#pending.push(toBinaryString(frame));
    this.#flush();
    return true;
  }

  close(reason = "closed") {
    if (this.#closed) {
      return;
    }
    this.#closed = true;
    this.#pending = [];
    try {
      this.#transport.close(Cr.NS_OK);
    } catch (e) {}
    this.onClose?.(reason);
  }

  #flush() {
    while (this.#pending.length && !this.#closed) {
      const chunk = this.#pending[0];
      let written;
      try {
        written = this.#output.write(
          chunk.substring(this.#pendingOffset),
          chunk.length - this.#pendingOffset
        );
      } catch (e) {
        if (e.result === Cr.NS_BASE_STREAM_WOULD_BLOCK) {
          written = 0;
        } else {
          this.close(`write failed: ${e.message}`);
          return;
        }
      }
      this.#pendingOffset += written;
      if (this.#pendingOffset < chunk.length) {
        if (!this.#waitingForWrite) {
          this.#waitingForWrite = true;
          this.#output.asyncWait(this, 0, 0, Services.tm.mainThread);
        }
        return;
      }
      this.#pending.shift();
      this.#pendingOffset = 0;
    }
  }

  // nsIOutputStreamCallback
  onOutputStreamReady() {
    this.#waitingForWrite = false;
    this.#flush();
  }

  // nsIRequestObserver
  onStartRequest() {}

  onStopRequest(request, status) {
    this.close(Components.isSuccessCode(status) ? "peer closed" : `status ${status}`);
  }

  // nsIStreamListener
  onDataAvailable(request, stream, offset, count) {
    const chunk = new Uint8Array(count);
    this.#binInput.readArrayBuffer(count, chunk.buffer);
    this.#append(chunk);
    while (!this.#closed && this.#buffer.length >= 4) {
      const len = new DataView(
        this.#buffer.buffer,
        this.#buffer.byteOffset,
        4
      ).getUint32(0, true);
      if (len > MAX_FRAME) {
        this.close("oversized frame from peer");
        return;
      }
      if (this.#buffer.length < 4 + len) {
        break;
      }
      const payload = this.#buffer.subarray(4, 4 + len);
      this.#buffer = this.#buffer.slice(4 + len);
      let message;
      try {
        message = JSON.parse(this.#decoder.decode(payload));
      } catch (e) {
        this.close("malformed frame from peer");
        return;
      }
      if (message === null || typeof message !== "object" || typeof message.t !== "string") {
        this.close("frame without message type");
        return;
      }
      try {
        this.onMessage(message);
      } catch (e) {
        console.error("melon-engine: error handling", message.t, e);
      }
    }
  }

  #append(chunk) {
    if (!this.#buffer.length) {
      this.#buffer = chunk;
      return;
    }
    const merged = new Uint8Array(this.#buffer.length + chunk.length);
    merged.set(this.#buffer, 0);
    merged.set(chunk, this.#buffer.length);
    this.#buffer = merged;
  }
}

IpcChannel.prototype.QueryInterface = ChromeUtils.generateQI([
  "nsIStreamListener",
  "nsIRequestObserver",
  "nsIOutputStreamCallback",
]);

function toBinaryString(bytes) {
  let out = "";
  const step = 0x8000;
  for (let i = 0; i < bytes.length; i += step) {
    out += String.fromCharCode.apply(null, bytes.subarray(i, i + step));
  }
  return out;
}
