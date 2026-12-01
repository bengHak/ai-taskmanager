#import <AppKit/AppKit.h>
#include <Carbon/Carbon.h>
#include <stdint.h>

static EventHotKeyRef attentionKey;
static EventHandlerRef attentionHandler;
static void (*attentionAction)(void);
static const OSType attentionSignature = 0x4149544d; // AITM

static OSStatus attentionPressed(EventHandlerCallRef next, EventRef event, void *context) {
    (void)next;
    (void)context;
    EventHotKeyID key;
    OSStatus status = GetEventParameter(event, kEventParamDirectObject, typeEventHotKeyID,
                                       NULL, sizeof(key), NULL, &key);
    if (status != noErr || key.signature != attentionSignature || key.id != 1 || !attentionAction) {
        return eventNotHandledErr;
    }
    // Process the foreground request while the system is delivering the shortcut.
    if (@available(macOS 14.0, *)) {
        [NSApp activate];
    } else {
        [NSApp activateIgnoringOtherApps:YES];
    }
    attentionAction();
    return noErr;
}

void aitm_attention_unregister(void) {
    if (attentionKey) UnregisterEventHotKey(attentionKey);
    if (attentionHandler) RemoveEventHandler(attentionHandler);
    attentionKey = NULL;
    attentionHandler = NULL;
    attentionAction = NULL;
}

int32_t aitm_attention_register(void (*action)(void)) {
    if (attentionKey) return noErr;
    EventTargetRef target = GetApplicationEventTarget();
    EventTypeSpec press = {kEventClassKeyboard, kEventHotKeyPressed};
    OSStatus status = InstallEventHandler(target, attentionPressed, 1, &press, NULL, &attentionHandler);
    if (status != noErr) return status;
    EventHotKeyID key = {attentionSignature, 1};
    status = RegisterEventHotKey(kVK_ANSI_A, controlKey | optionKey | cmdKey, key, target, 0, &attentionKey);
    if (status == noErr) {
        attentionAction = action;
    } else {
        aitm_attention_unregister();
    }
    return status;
}
