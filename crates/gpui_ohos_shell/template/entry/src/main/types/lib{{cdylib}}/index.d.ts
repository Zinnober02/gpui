import { NodeContent } from '@kit.ArkUI';

/// 模板只调用这 11 个入口，声明与 gpui_ohos 的导出表一致。
export const setupApplication: (appContext: Object, kitFactories: Object) => void;
export const handleAbilityOnCreate: (ability: Object, context: Object, want: Object) => void;
export const handleAbilityOnDestroy: (ability: Object) => void;
export const handleAbilityOnNewWant: (ability: Object, want: Object) => void;
export const handleAbilityOnWindowStageCreate: (ability: Object, windowStage: Object) => void;
export const handleAbilityOnWindowStageDestroy: (ability: Object) => void;
export const handleAbilityOnForeground: (ability: Object) => void;
export const handleAbilityOnBackground: (ability: Object) => void;
export const handleMemoryLevel: (level: number) => void;
export const attachWindowPage: (windowId: string, nodeContent: NodeContent) => void;
export const detachWindowPage: (windowId: string) => void;