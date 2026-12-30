// hvigor 的 SignHap 只给 ets/modules.abc 与 libs/**/*.so 建立签名映射，libs/ 下的可执行
// 文件没有映射，设备装机报 9568393 verify code signature failed，所以要用自己的签名器重签一遍。
import fs from 'node:fs';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { hapTasks, OhosPluginId, OhosHapContext, Target } from '@ohos/hvigor-ohos-plugin';
import { hvigor, HvigorNode, HvigorPlugin, TaskInput } from '@ohos/hvigor';

const ENTRY_DIR = __dirname;
const PROJECT_DIR = path.dirname(ENTRY_DIR);
const SIGNING_FILE = path.join(PROJECT_DIR, 'ohos-signing.json');

interface SigningPaths {
  signer: string;
  materialScript: string;
  materialDir: string;
}

interface SigningSource {
  storeFile: string;
  certFile: string;
  profileFile: string;
}

const MATERIAL_FILES = ['sign_key_pkcs8.pem', 'cert-chain.pem', 'profile.p7b'];

function addInput(input: TaskInput, file: string): void {
  if (fs.existsSync(file)) {
    input.file(file);
  }
}

function signingPaths(): SigningPaths {
  if (!fs.existsSync(SIGNING_FILE)) {
    throw new Error(`resign hap: ${SIGNING_FILE} 不存在，先跑生成器`);
  }
  return JSON.parse(fs.readFileSync(SIGNING_FILE, 'utf8')) as SigningPaths;
}

class ResignHapPlugin implements HvigorPlugin {
  pluginId = 'resignHap';

  async apply(node: HvigorNode): Promise<void> {
    hvigor.nodesEvaluated(() => {
      const hapContext = node.getContext(OhosPluginId.OHOS_HAP_PLUGIN) as OhosHapContext | undefined;
      if (!hapContext) {
        // 没有上下文就注册不了重签任务，包里的 bin 装机会报 9568393，这里让构建直接失败。
        throw new Error('resign hap: 取不到 HAP 上下文');
      }
      hapContext.targets((target: Target) => {
        const targetName = target.getTargetName();
        const outputDir = target.getBuildTargetOutputPath();
        const unsigned = path.join(outputDir, 'entry-default-unsigned.hap');
        const signed = path.join(outputDir, 'entry-default-signed.hap');
        node.registerTask({
          name: `${targetName}@ResignHap`,
          async run() {
            const paths = signingPaths();
            if (!fs.existsSync(unsigned)) {
              throw new Error(`resign hap: ${unsigned} 不存在，无法重签`);
            }
            if (!fs.existsSync(paths.signer)) {
              throw new Error(`resign hap: 签名器不在 ${paths.signer}`);
            }
            fs.mkdirSync(paths.materialDir, { recursive: true });
            // 物料导出的失败原因写在 stderr 上，转到构建日志里才看得到。
            execFileSync('node', [paths.materialScript, PROJECT_DIR, paths.materialDir, 'default'], {
              stdio: 'inherit',
            });
            execFileSync(
              paths.signer,
              [
                path.join(paths.materialDir, 'sign_key_pkcs8.pem'),
                path.join(paths.materialDir, 'cert-chain.pem'),
                path.join(paths.materialDir, 'profile.p7b'),
                unsigned,
                signed,
              ],
              { stdio: 'inherit' }
            );
            if (!fs.existsSync(signed)) {
              throw new Error(`resign hap: 签名器没有产出 ${signed}`);
            }
          },
          input(input: TaskInput) {
            addInput(input, unsigned);
            addInput(input, SIGNING_FILE);
            addInput(input, path.join(PROJECT_DIR, 'build-profile.json5'));
            if (fs.existsSync(SIGNING_FILE)) {
              const paths = signingPaths();
              addInput(input, paths.signer);
              addInput(input, paths.materialScript);
              for (const name of MATERIAL_FILES) {
                addInput(input, path.join(paths.materialDir, name));
              }
              // source.json 记着三份签名物料的路径，物料换了 hvigor 才会重新导出与重签。
              const sourceFile = path.join(paths.materialDir, 'source.json');
              if (fs.existsSync(sourceFile)) {
                const source = JSON.parse(fs.readFileSync(sourceFile, 'utf8')) as SigningSource;
                for (const file of [source.storeFile, source.certFile, source.profileFile]) {
                  addInput(input, file);
                }
              }
            }
          },
          dependencies: [`${targetName}@SignHap`],
          postDependencies: ['assembleHap'],
        });
      });
    });
  }
}

export default {
  system: hapTasks,
  plugins: [new ResignHapPlugin()],
};
