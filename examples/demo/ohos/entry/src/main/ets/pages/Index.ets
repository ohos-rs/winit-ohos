import { DefaultXComponent } from '@ohos-rs/ability';

@Entry
@Component
struct Index {
  build() {
    Stack() {
      DefaultXComponent({ moduleName: 'winit_ohos_demo' })
    }
    .width('100%')
    .height('100%')
  }
}
