// Minimal ES module host glue for U-Lang freestanding WebAssembly modules.

const utf8Decoder = new TextDecoder("utf-8");

/**
 * Load, instantiate, and execute a U-Lang `.wasm` binary compiled with
 * `--target wasm32-freestanding`.
 *
 * @param {string | URL} url - Path or URL to the compiled `.wasm` file.
 * @param {(line: string) => void} [onLog] - Callback invoked for each `print(...)` call.
 * @returns {Promise<{ exitCode: number, instance: WebAssembly.Instance, exports: WebAssembly.Exports }>}
 */
export async function loadUWasm(url, onLog = (line) => console.log(line)) {
    let wasmMemory = null;

    const imports = {
        env: {
            /**
             * Host logging callback imported by U-Lang freestanding WASM runtime.
             * @param {number} ptr - Byte offset into linear memory.
             * @param {number} len - Byte length of UTF-8 message.
             */
            u_host_log(ptr, len) {
                if (!wasmMemory) {
                    return;
                }
                const bytes = new Uint8Array(wasmMemory.buffer, ptr >>> 0, len >>> 0);
                const text = utf8Decoder.decode(bytes);
                onLog(text);
            },
        },
    };

    const response = await fetch(url);
    if (!response.ok) {
        throw new Error(`Failed to fetch ${url}: ${response.status} ${response.statusText}`);
    }

    let result;
    if (
        typeof WebAssembly.instantiateStreaming === "function" &&
        (response.headers.get("content-type") || "").includes("application/wasm")
    ) {
        result = await WebAssembly.instantiateStreaming(response, imports);
    } else {
        const buffer = await response.arrayBuffer();
        result = await WebAssembly.instantiate(buffer, imports);
    }

    const { instance } = result;
    wasmMemory = instance.exports.memory;

    if (typeof instance.exports.u_main !== "function") {
        throw new Error("WASM module does not export u_main()");
    }

    const exitCode = instance.exports.u_main();
    return {
        exitCode,
        instance,
        exports: instance.exports,
    };
}
