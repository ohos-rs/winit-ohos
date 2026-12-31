import { KeyboardAvoidMode } from '@kit.ArkUI';
import {
  BridgeLifecycleEvent,
  BridgePluginHookContext,
  LazyPlugin,
  NativeAbility,
} from '@ohos-rs/ability';
import { AccessibilityPlugin } from '@ohos-rs/ability-plugin-accessibility';
import { AppControlPlugin } from '@ohos-rs/ability-plugin-app-control';
import { ClipboardPlugin } from '@ohos-rs/ability-plugin-clipboard';
import { FilesPlugin } from '@ohos-rs/ability-plugin-files';
import { HmsFilesProvider } from '@ohos-rs/ability-plugin-files-hms';
import { MenuPlugin } from '@ohos-rs/ability-plugin-menu';
import { NotificationPlugin } from '@ohos-rs/ability-plugin-notification';
import { PermissionPlugin } from '@ohos-rs/ability-plugin-permission';
import { SystemStatePlugin } from '@ohos-rs/ability-plugin-system-state';
import { UrlPlugin } from '@ohos-rs/ability-plugin-url';
import { WindowPlugin } from '@ohos-rs/ability-plugin-window';

class DemoWindowPlugin extends WindowPlugin {
  override async onLifecycle(
    event: BridgeLifecycleEvent,
    context: BridgePluginHookContext,
  ): Promise<void> {
    await super.onLifecycle(event, context);
    if (event.kind === 'ui-context-ready') {
      context.getUIContext().setKeyboardAvoidMode(KeyboardAvoidMode.RESIZE);
    }
  }
}

export default class EntryAbility extends NativeAbility {
  public moduleName: string = 'winit_ohos_demo';
  public defaultPage: boolean = true;
  public independentWindowAbility: string = 'WindowAbility';
  public bridgePlugins = [
    new LazyPlugin(() => new MenuPlugin()),
    new LazyPlugin(() => new NotificationPlugin({ scheme: 'winit-ohos-demo' })),
    new LazyPlugin(() => new SystemStatePlugin()),
    new LazyPlugin(() => new AccessibilityPlugin()),
    new LazyPlugin(() => new PermissionPlugin()),
    new LazyPlugin(() => new DemoWindowPlugin()),
    new LazyPlugin(() => new ClipboardPlugin()),
    new LazyPlugin(() => new UrlPlugin()),
    new LazyPlugin(() => new FilesPlugin(new HmsFilesProvider())),
    new LazyPlugin(() => new AppControlPlugin()),
  ];
}
