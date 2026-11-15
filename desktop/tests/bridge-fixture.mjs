// Synthetic extension client for the owned native Windows and KDE fixtures.
// It speaks the encrypted bridge protocol independently of the extension.
import {randomBytes, webcrypto} from "node:crypto";
import path from "node:path";
import {pathToFileURL} from "node:url";

const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8", {fatal:true});
const hex = (length) => randomBytes(length).toString("hex");

function decodeBase64(value, limit) {
    if (typeof value !== "string" || value.length > Math.ceil(limit / 3) * 4 || value.length % 4 !== 0) {
        throw new Error("Invalid bridge ciphertext encoding");
    }
    const bytes = Buffer.from(value, "base64");
    if (bytes.length > limit || bytes.toString("base64") !== value) throw new Error("Invalid bridge ciphertext encoding");
    return bytes;
}

function decodeHex(value, length) {
    if (typeof value !== "string" || value.length !== length * 2 || !/^[a-f0-9]+$/.test(value)) {
        throw new Error("Invalid bridge nonce");
    }
    return Buffer.from(value, "hex");
}

export async function requestBridge(pairingCode, payload, origin = "moz-extension://warp-fixture") {
    const parts = pairingCode.split(":");
    if (parts.length !== 2 || !/^\d{1,5}$/.test(parts[0])) throw new Error("Invalid bridge pairing code");
    const port = Number(parts[0]);
    if (port < 1 || port > 65535) throw new Error("Invalid bridge pairing port");
    const key = await webcrypto.subtle.importKey("raw", decodeHex(parts[1], 16), "AES-GCM", false, ["encrypt", "decrypt"]);
    const url = `http://127.0.0.1:${port}/bridge`;
    const post = async body => {
        const response = await fetch(url, {
            method:"POST", headers:{"Content-Type":"text/plain", Origin:origin},
            body:JSON.stringify(body), redirect:"error", cache:"no-store"
        });
        if (!response.ok) throw new Error(`Bridge HTTP ${response.status}`);
        return response.json();
    };

    const client = hex(32);
    const hello = await post({action:"challenge", nonce:client});
    if (hello.error) throw new Error(`Bridge challenge failed: ${hello.error}`);
    decodeHex(hello.challenge, 16);
    const proof = await webcrypto.subtle.decrypt({
        name:"AES-GCM", iv:decodeHex(hello.iv, 12),
        additionalData:encoder.encode(`window-warp/bridge/v1/proof/${client}/${hello.challenge}`)
    }, key, decodeBase64(hello.proof, 128));
    if (decoder.decode(proof) !== "window-warp-bridge-proof-v1") throw new Error("Invalid bridge proof");

    const requestIv = hex(12);
    const ciphertext = await webcrypto.subtle.encrypt({
        name:"AES-GCM", iv:decodeHex(requestIv, 12),
        additionalData:encoder.encode(`window-warp/bridge/v1/request/${client}/${hello.challenge}`)
    }, key, encoder.encode(JSON.stringify(payload)));
    const response = await post({action:"secure", challenge:hello.challenge, iv:requestIv, ciphertext:Buffer.from(ciphertext).toString("base64")});
    if (response.error) throw new Error(`Bridge request failed: ${response.error}`);
    const result = await webcrypto.subtle.decrypt({
        name:"AES-GCM", iv:decodeHex(response.iv, 12),
        additionalData:encoder.encode(`window-warp/bridge/v1/response/${client}/${hello.challenge}/${requestIv}`)
    }, key, decodeBase64(response.ciphertext, 4 * 1024 * 1024 + 16));
    return JSON.parse(decoder.decode(result));
}

// KDE's Python GUI harness uses this same independent client via stdin, so the
// disposable pairing code is not exposed in process command-line arguments.
if (process.argv[1] && pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url) {
    try {
        const chunks = [];
        for await (const chunk of process.stdin) chunks.push(chunk);
        const input = JSON.parse(Buffer.concat(chunks).toString("utf8"));
        process.stdout.write(JSON.stringify(await requestBridge(input.pairingCode, input.payload, input.origin)));
    } catch (error) {
        process.stderr.write(`${error instanceof Error ? error.message : String(error)}\n`);
        process.exitCode = 1;
    }
}
