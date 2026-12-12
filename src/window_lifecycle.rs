#[derive(Debug, Default)]
pub(crate) struct WindowLifecycle {
    pub(crate) surface_available: bool,
    pub(crate) dropped_by_app: bool,
    pub(crate) closed: bool,
}

impl WindowLifecycle {
    pub(crate) fn surface_created(&mut self) {
        self.surface_available = true;
    }

    pub(crate) fn presentable(&self, visible: bool, minimized: bool) -> bool {
        self.surface_available && visible && !minimized && !self.closed && !self.dropped_by_app
    }
}
