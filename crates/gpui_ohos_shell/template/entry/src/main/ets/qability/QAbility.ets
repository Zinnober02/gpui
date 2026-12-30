import { AbilityConstant, UIAbility, Want } from '@kit.AbilityKit';
import { window } from '@kit.ArkUI';
import nativeEntry from 'lib{{cdylib}}.so';
import { kitFactories } from '../common/OhosExportModules';

let applicationSetup: boolean = false;

export default class QAbility extends UIAbility {
  onCreate(want: Want, _launchParam: AbilityConstant.LaunchParam): void {
    if (!applicationSetup) {
      nativeEntry.setupApplication(this.context.getApplicationContext(), kitFactories);
      // setupApplication 抛异常时下一次 onCreate 还要重试。
      applicationSetup = true;
    }
    nativeEntry.handleAbilityOnCreate(this, this.context, want);
  }

  onWindowStageCreate(windowStage: window.WindowStage): void {
    nativeEntry.handleAbilityOnWindowStageCreate(this, windowStage);
  }

  onWindowStageDestroy(): void {
    nativeEntry.handleAbilityOnWindowStageDestroy(this);
  }

  onDestroy(): void {
    nativeEntry.handleAbilityOnDestroy(this);
  }

  onNewWant(want: Want, _launchParam: AbilityConstant.LaunchParam): void {
    nativeEntry.handleAbilityOnNewWant(this, want);
  }

  onForeground(): void {
    nativeEntry.handleAbilityOnForeground(this);
  }

  onBackground(): void {
    nativeEntry.handleAbilityOnBackground(this);
  }

  onMemoryLevel(level: AbilityConstant.MemoryLevel): void {
    nativeEntry.handleMemoryLevel(level);
  }
}
