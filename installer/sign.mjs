import { createHash, createPrivateKey, createPublicKey, generateKeyPairSync, randomBytes, sign } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";

const version = process.env.APP_VERSION;
if (!/^\d+\.\d+\.\d+$/.test(version)) throw new Error("Invalid APP_VERSION");

const test = process.argv[2] === "--test";
if (!test && process.env.GITHUB_REF !== "refs/tags/v" + version)
  throw new Error("The release tag must match Cargo.toml");
if (!test && !process.env.SONOVEK_SIGNING_KEY)
  throw new Error("Missing SONOVEK_SIGNING_KEY secret");

const key = test ? generateKeyPairSync("ed25519").privateKey
  : createPrivateKey(process.env.SONOVEK_SIGNING_KEY);
const raw = Buffer.from(createPublicKey(key).export({ format: "jwk" }).x, "base64url");
const pub = test ? Buffer.concat([Buffer.from("Ed"), randomBytes(8), raw])
  : Buffer.from(readFileSync("assets/updater.pub", "utf8").trim(), "base64");
if (key.asymmetricKeyType !== "ed25519" || pub.length !== 42 ||
    pub.toString("ascii", 0, 2) !== "Ed" || !raw.equals(pub.subarray(10)))
  throw new Error("Signing key does not match assets/updater.pub");
if (test) writeFileSync("dist/test.pub", pub.toString("base64"));

// Minisign prehashed Ed25519 envelope. The Rust client verifies both signatures
// before publication, including the version in the authenticated comment.
function minisign(bytes, name) {
  const comment = "version:" + version + "\tfile:" + name;
  const digest = createHash("blake2b512").update(bytes).digest();
  const signature = sign(null, digest, key);
  const packet = Buffer.concat([Buffer.from("ED"), pub.subarray(2, 10), signature]);
  const global = sign(null, Buffer.concat([signature, Buffer.from(comment)]), key);
  const document = [
    "untrusted comment: Sonovek release",
    packet.toString("base64"),
    "trusted comment: " + comment,
    global.toString("base64"),
    "",
  ].join("\n");
  writeFileSync("dist/" + name + ".minisig", document);
  return document;
}

const packages = [
  ["Sonovek-" + version + "-x64-Setup.exe", "windows", "x86_64", "exe"],
  ["Sonovek-" + version + "-macos-arm64.dmg", "macos", "arm64", "dmg"],
];
const assets = packages.map(([name, os, arch, format]) => {
  const file = readFileSync("dist/" + name);
  return {
    name,
    url: "https://github.com/megoRU/sonovek/releases/download/v" + version + "/" + name,
    os, arch, format, size: file.length,
    sha256: createHash("sha256").update(file).digest("hex"),
    signature: minisign(file, name),
  };
});
const manifest = {
  schema_version: 1,
  app_id: "com.sonovek.studio",
  version,
  assets,
};
const body = Buffer.from(JSON.stringify(manifest, null, 2) + "\n");
writeFileSync("dist/latest.json", body);
minisign(body, "latest.json");
