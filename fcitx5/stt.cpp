// Local dictation only. Never generate keys or interact with the clipboard.
#include <fcitx-module/dbus/dbus_public.h>
#include <fcitx-utils/dbus/objectvtable.h>
#include <fcitx/addonfactory.h>
#include <fcitx/addonmanager.h>
#include <fcitx/inputcontext.h>
#include <fcitx/inputpanel.h>
#include <fcitx/instance.h>
#include <string>

namespace {
using namespace fcitx;

class Dictation final : public AddonInstance, public dbus::ObjectVTable<Dictation> {
    Instance *instance_;
    dbus::Bus *bus_;
    uint64_t generation_ = 1;
    std::unique_ptr<HandlerTableEntry<EventHandler>> focus_;

    InputContext *target() {
        auto *message = currentMessage();
        if (!message || message->sender().empty() ||
            message->sender() != bus_->serviceOwner("dev.stt.Dictation", 100000)) {
            return nullptr;
        }
        auto *ic = instance_->lastFocusedInputContext();
        if (!ic || !ic->hasFocus() ||
            ic->capabilityFlags().testAny(CapabilityFlag::PasswordOrSensitive) ||
            ic->capabilityFlags().test(CapabilityFlag::Disable) ||
            !ic->inputPanel().preedit().empty() || !ic->inputPanel().clientPreedit().empty()) {
            return nullptr;
        }
        return ic;
    }

    std::string token(InputContext *ic) {
        return bus_->uniqueName() + "/" + std::to_string(generation_) + "/" +
               std::to_string(std::hash<std::string_view>{}(std::string_view(
                   reinterpret_cast<const char *>(ic->uuid().data()), ic->uuid().size())));
    }

    std::string focus() {
        auto *ic = target();
        return ic ? token(ic) : "";
    }

    bool commit(const std::string &id, const std::string &text) {
        auto *ic = target();
        if (!ic || token(ic) != id || text.empty() || text.size() > 65535 ||
            text.find_first_of("\r\t") != std::string::npos) {
            return false;
        }
        // Newlines are text only for editors that explicitly advertise multiline.
        // Never send them to terminals, even if they set the multiline flag.
        if (text.find('\n') != std::string::npos &&
            (!ic->capabilityFlags().test(CapabilityFlag::Multiline) ||
             ic->capabilityFlags().test(CapabilityFlag::Terminal))) {
            return false;
        }
        ic->commitString(text);
        return true;
    }

    FCITX_OBJECT_VTABLE_METHOD(focus, "Focus", "", "s");
    FCITX_OBJECT_VTABLE_METHOD(commit, "Commit", "ss", "b");

  public:
    explicit Dictation(AddonManager *manager) : instance_(manager->instance()) {
        auto *module = manager->addon("dbus", true);
        if (!module)
            return;
        bus_ = module->call<IDBusModule::bus>();
        if (!bus_)
            return;
        focus_ = instance_->watchEvent(EventType::InputContextFocusOut,
                                       EventWatcherPhase::PreInputMethod,
                                       [this](Event &) { ++generation_; });
        bus_->addObjectVTable("/stt", "dev.stt.Input1", *this);
    }
};

class Factory final : public AddonFactory {
    AddonInstance *create(AddonManager *manager) override { return new Dictation(manager); }
};
} // namespace
FCITX_ADDON_FACTORY_V2(stt, Factory)
