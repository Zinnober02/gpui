import { NodeContent } from '@kit.ArkUI';
import nativeEntry from 'lib{{cdylib}}.so';

// useSharedStorage 绑定 loadContent 交来的那份 LocalStorage，窗口 id 从那里读。
@Entry({ useSharedStorage: true })
@Component
struct WindowPage {
  @LocalStorageLink('gpuiWindowId') windowId: string = '';
  private nodeContent: NodeContent = new NodeContent();

  aboutToAppear(): void {
    nativeEntry.attachWindowPage(this.windowId, this.nodeContent);
  }

  aboutToDisappear(): void {
    nativeEntry.detachWindowPage(this.windowId);
  }

  build() {
    Column() {
      ContentSlot(this.nodeContent)
    }
    .width('100%')
    .height('100%')
    .backgroundColor(Color.Transparent)
  }
}