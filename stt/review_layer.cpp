// Configure only the review dialog. Menus and other Qt windows keep xdg-shell.
#include <LayerShellQt/Window>
#include <QEvent>
#include <QWindow>

// Even on-demand surfaces can take focus on mapping under focus-follows-mouse.
class ClickToEdit final : public QObject {
    QWindow *window_;
    LayerShellQt::Window *layer_;

public:
    ClickToEdit(QWindow *window, LayerShellQt::Window *layer)
        : QObject(window), window_(window), layer_(layer) {
        window->installEventFilter(this);
    }
    bool eventFilter(QObject *, QEvent *event) override {
        if (event->type() == QEvent::MouseButtonPress ||
            event->type() == QEvent::TouchBegin) {
            layer_->setKeyboardInteractivity(LayerShellQt::Window::KeyboardInteractivityOnDemand);
            window_->requestActivate();
        } else if (event->type() == QEvent::FocusOut) {
            layer_->setKeyboardInteractivity(LayerShellQt::Window::KeyboardInteractivityNone);
        }
        return false;
    }
};

extern "C" void configure_review(QWindow *window) {
    using Layer = LayerShellQt::Window;
    auto *layer = Layer::get(window);
    layer->setScope(QStringLiteral("stt-review"));
    layer->setLayer(Layer::LayerTop);
    layer->setAnchors(Layer::Anchors(Layer::AnchorTop) | Layer::AnchorRight);
    layer->setMargins(QMargins(0, 16, 16, 0));
    layer->setExclusiveZone(0);
    layer->setKeyboardInteractivity(Layer::KeyboardInteractivityNone);
    layer->setActivateOnShow(false);
    new ClickToEdit(window, layer);
}

// Captions are never interactive, even after a pointer or touch event.
extern "C" void configure_caption(QWindow *window) {
    using Layer = LayerShellQt::Window;
    auto *layer = Layer::get(window);
    layer->setScope(QStringLiteral("stt-caption"));
    layer->setLayer(Layer::LayerOverlay);
    layer->setAnchors(Layer::AnchorBottom);
    layer->setMargins(QMargins(0, 0, 0, 48));
    layer->setExclusiveZone(0);
    layer->setKeyboardInteractivity(Layer::KeyboardInteractivityNone);
    layer->setActivateOnShow(false);
}
