// 把 build-profile.json5 里当前 product 的签名物料导出成 hap-signer 需要的三份文件，并写下
// source.json：entry/hvigorfile.ts 的 input 用它把 p12、cer、p7b 登记成重签任务的输入。
// 口令由 devecocli 以加密形式写在配置里，密钥放在 p12 同级的 material 目录。
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';

const COMPONENT = new Int8Array([49,243,9,115,214,175,91,184,211,190,177,88,101,131,192,119]);

function fail(message) {
  console.error('signing-material: ' + message);
  process.exit(1);
}

function loadJson5() {
  const candidates = [process.env.DEVECO_JSON5_DIR, findInDevecoCli()].filter(Boolean);
  for (const dir of candidates) {
    try {
      return createRequire(path.join(dir, 'package.json'))('json5');
    } catch {
      continue;
    }
  }
  fail('找不到 json5 解析器；设 DEVECO_JSON5_DIR 指向 devecocli 里的 node_modules/json5');
}

function findInDevecoCli() {
  try {
    const bin = execFileSync('sh', ['-c', 'command -v devecocli'], { encoding: 'utf8' }).trim();
    const real = fs.realpathSync(bin);
    return path.join(path.dirname(real), 'node_modules', 'json5');
  } catch {
    return null;
  }
}

function readDirBytes(target) {
  const stat = fs.statSync(target);
  if (stat.isDirectory()) {
    const entries = fs.readdirSync(target).filter((name) => name !== '.DS_Store');
    if (entries.length !== 1) fail('目录里应该只有一个文件: ' + target);
    return new Int8Array(fs.readFileSync(path.join(target, entries[0])));
  }
  return new Int8Array(fs.readFileSync(target));
}

function xor(a, b) {
  const out = new Int8Array(a.byteLength);
  for (let i = 0; i < a.byteLength; i++) out[i] = a[i] ^ b[i];
  return out;
}

function decrypt(key, data) {
  const header = ((data[0] & 255) << 24) | ((data[1] & 255) << 16) | ((data[2] & 255) << 8) | (data[3] & 255);
  const ivLength = data.length - 4 - header;
  const iv = Buffer.from(data.slice(4, 4 + ivLength));
  const tag = Buffer.from(data.slice(data.length - 16));
  const decipher = crypto.createDecipheriv('aes-128-gcm', Buffer.from(key), iv);
  decipher.setAuthTag(tag);
  const body = Buffer.from(data.subarray(4 + ivLength, data.length - 16));
  return Buffer.concat([decipher.update(body), decipher.final()]);
}

function materialKey(materialDir) {
  const fdDir = path.join(materialDir, 'fd');
  const parts = fs.readdirSync(fdDir).filter((name) => name !== '.DS_Store').map((name) => readDirBytes(path.join(fdDir, name)));
  const acBytes = readDirBytes(path.join(materialDir, 'ac'));
  let acc = xor(parts[0], parts[1]);
  for (const part of [...parts.slice(2), COMPONENT]) acc = xor(acc, part);
  const rootKey = new Int8Array(crypto.pbkdf2Sync(Buffer.from(acc).toString(), Buffer.from(acBytes), 10000, 16, 'sha256'));
  return new Int8Array(decrypt(rootKey, readDirBytes(path.join(materialDir, 'ce'))));
}

function passwordKey(storeFile) {
  const materialDir = path.join(path.dirname(storeFile), 'material');
  if (!fs.existsSync(materialDir)) fail('没有找到 material 目录: ' + materialDir);
  return materialKey(materialDir);
}

function decryptPassword(key, material, field) {
  const encrypted = material[field];
  if (typeof encrypted !== 'string' || encrypted.length % 2 !== 0) fail(field + ' 不是可解的口令串');
  return decrypt(key, new Int8Array(Buffer.from(encrypted, 'hex'))).toString('utf-8');
}

function run(command, args, input) {
  return execFileSync(command, args, { input, encoding: 'buffer', stdio: ['pipe', 'pipe', 'pipe'] });
}

const projectDir = path.resolve(process.argv[2] || '.');
const outDir = path.resolve(process.argv[3] || path.join(projectDir, 'signing-material'));
const product = process.argv[4] || 'default';
const JSON5 = loadJson5();
const profilePath = path.join(projectDir, 'build-profile.json5');
if (!fs.existsSync(profilePath)) fail('没有 build-profile.json5: ' + profilePath);
const buildProfile = JSON5.parse(fs.readFileSync(profilePath, 'utf8'));
const app = buildProfile.app || {};
const target = (app.products || []).find((item) => item.name === product);
if (!target) fail('产品不存在: ' + product);
const config = (app.signingConfigs || []).find((item) => item.name === target.signingConfig);
if (!config || !config.material) fail('产品 ' + product + ' 没有指向可用的签名配置');

const material = config.material;
const storeFile = material.storeFile;
const certFile = material.certpath;
const profileFile = material.profile;
for (const file of [storeFile, certFile, profileFile]) {
  if (!file || !fs.existsSync(file)) fail('签名文件不存在: ' + file);
}

// openssl 读 p12 只有一个口令入口（-passin），存储口令与密钥口令必须相同。
const passwordKeyBytes = passwordKey(storeFile);
const password = decryptPassword(passwordKeyBytes, material, 'storePassword');
const keyPassword = decryptPassword(passwordKeyBytes, material, 'keyPassword');
if (keyPassword !== password) {
  fail('keyPassword 与 storePassword 不同；openssl 读 p12 只能用一个口令，配置里要填成一致');
}
fs.mkdirSync(outDir, { recursive: true });

const keyPem = run('openssl', ['pkcs12', '-legacy', '-in', storeFile, '-nocerts', '-nodes', '-passin', 'pass:' + password]);
const pkcs8 = run('openssl', ['pkcs8', '-topk8', '-nocrypt'], keyPem);
fs.writeFileSync(path.join(outDir, 'sign_key_pkcs8.pem'), pkcs8);

// 证书链按签发文件里的顺序原样保留：根 CA 在最前，叶子在最后，hap-signer 按这个顺序认。
fs.copyFileSync(certFile, path.join(outDir, 'cert-chain.pem'));
fs.copyFileSync(profileFile, path.join(outDir, 'profile.p7b'));

fs.writeFileSync(path.join(outDir, 'source.json'), JSON.stringify({
  product,
  storeFile,
  certFile,
  profileFile,
}, null, 2) + '\n');

console.log('signing-material: ' + outDir);
