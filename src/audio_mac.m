#import <AudioToolbox/AudioToolbox.h>
#import <Carbon/Carbon.h>
#import <CoreAudio/AudioHardwareTapping.h>
#import <CoreAudio/CATapDescription.h>
#import <CoreAudio/CoreAudio.h>
#import <Foundation/Foundation.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

typedef void (*IAAudioPCMCallback)(void *context, const float *samples, uint32_t frames,
                                   uint32_t channels, double sampleRate);
typedef void (*IAAudioEventCallback)(void *context, uint32_t code, const char *detail);
typedef void (*IAAudioReleaseCallback)(void *context);
typedef void (*IAHotkeyEventCallback)(void *context, uint32_t code);
typedef void (*IAHotkeyReleaseCallback)(void *context);

enum {
    IA_AUDIO_EVENT_DEVICE_LOST = 1,
    IA_AUDIO_EVENT_PERMISSION_DENIED = 2,
};

enum {
    IA_HOTKEY_DOWN = 1,
    IA_HOTKEY_UP = 2,
};

enum {
    IA_ERR_OK = 0,
    IA_ERR_UNAVAILABLE = -1,
    IA_ERR_PERMISSION = -2,
    IA_ERR_CONFLICT = -9878, // eventHotKeyExistsErr
};

// ============================================================================
// Device helpers
// ============================================================================

static AudioDeviceID defaultOutputDeviceID(void) {
    AudioDeviceID device = kAudioObjectUnknown;
    UInt32 size = sizeof(device);
    AudioObjectPropertyAddress addr = {
        kAudioHardwarePropertyDefaultOutputDevice,
        kAudioObjectPropertyScopeGlobal,
        kAudioObjectPropertyElementMain,
    };
    OSStatus status = AudioObjectGetPropertyData(kAudioObjectSystemObject, &addr, 0, NULL, &size, &device);
    return status == noErr ? device : kAudioObjectUnknown;
}

static AudioDeviceID deviceIDForUID(NSString *uid) {
    if (uid.length == 0) return kAudioObjectUnknown;
    CFStringRef cfUID = (__bridge CFStringRef)uid;
    AudioDeviceID device = kAudioObjectUnknown;
    UInt32 size = sizeof(device);
    AudioObjectPropertyAddress addr = {
        kAudioHardwarePropertyTranslateUIDToDevice,
        kAudioObjectPropertyScopeGlobal,
        kAudioObjectPropertyElementMain,
    };
    OSStatus status = AudioObjectGetPropertyData(kAudioObjectSystemObject, &addr, sizeof(cfUID), &cfUID, &size, &device);
    return status == noErr ? device : kAudioObjectUnknown;
}

static NSString *copyDeviceStringProperty(AudioObjectID obj, AudioObjectPropertySelector selector) {
    CFStringRef value = NULL;
    UInt32 size = sizeof(value);
    AudioObjectPropertyAddress addr = {
        selector,
        kAudioObjectPropertyScopeGlobal,
        kAudioObjectPropertyElementMain,
    };
    if (AudioObjectGetPropertyData(obj, &addr, 0, NULL, &size, &value) != noErr || value == NULL) {
        return nil;
    }
    return CFBridgingRelease(value);
}

static BOOL deviceHasOutputStreams(AudioDeviceID device) {
    AudioObjectPropertyAddress addr = {
        kAudioDevicePropertyStreams,
        kAudioDevicePropertyScopeOutput,
        kAudioObjectPropertyElementMain,
    };
    UInt32 size = 0;
    if (AudioObjectGetPropertyDataSize(device, &addr, 0, NULL, &size) != noErr) return NO;
    return size >= sizeof(AudioStreamID);
}

static BOOL deviceIsAlive(AudioDeviceID device) {
    if (device == kAudioObjectUnknown) return NO;
    UInt32 alive = 0;
    UInt32 size = sizeof(alive);
    AudioObjectPropertyAddress addr = {
        kAudioDevicePropertyDeviceIsAlive,
        kAudioObjectPropertyScopeGlobal,
        kAudioObjectPropertyElementMain,
    };
    if (AudioObjectGetPropertyData(device, &addr, 0, NULL, &size, &alive) != noErr) return NO;
    return alive != 0;
}

static AudioObjectID ownProcessObjectID(void) {
    pid_t pid = getpid();
    AudioObjectID obj = kAudioObjectUnknown;
    UInt32 size = sizeof(obj);
    AudioObjectPropertyAddress addr = {
        kAudioHardwarePropertyTranslatePIDToProcessObject,
        kAudioObjectPropertyScopeGlobal,
        kAudioObjectPropertyElementMain,
    };
    OSStatus status = AudioObjectGetPropertyData(kAudioObjectSystemObject, &addr, sizeof(pid), &pid, &size, &obj);
    return status == noErr ? obj : kAudioObjectUnknown;
}

size_t ia_audio_default_output_name(char *outName, size_t capacity) {
    if (outName == NULL || capacity == 0) return 0;
    AudioDeviceID device = defaultOutputDeviceID();
    if (device == kAudioObjectUnknown) return 0;
    NSString *name = copyDeviceStringProperty(device, kAudioObjectPropertyName);
    if (name.length == 0) return 0;
    NSData *data = [name dataUsingEncoding:NSUTF8StringEncoding];
    size_t len = data.length < capacity ? data.length : capacity;
    if (len > 0) memcpy(outName, data.bytes, len);
    return len;
}

size_t ia_audio_list_devices(char *outJson, size_t capacity) {
    if (outJson == NULL || capacity == 0) return 0;
    AudioObjectPropertyAddress addr = {
        kAudioHardwarePropertyDevices,
        kAudioObjectPropertyScopeGlobal,
        kAudioObjectPropertyElementMain,
    };
    UInt32 size = 0;
    if (AudioObjectGetPropertyDataSize(kAudioObjectSystemObject, &addr, 0, NULL, &size) != noErr || size == 0) {
        return 0;
    }
    UInt32 count = size / sizeof(AudioDeviceID);
    AudioDeviceID *devices = calloc(count, sizeof(AudioDeviceID));
    if (!devices) return 0;
    if (AudioObjectGetPropertyData(kAudioObjectSystemObject, &addr, 0, NULL, &size, devices) != noErr) {
        free(devices);
        return 0;
    }
    AudioDeviceID defaultID = defaultOutputDeviceID();
    NSMutableArray *list = [NSMutableArray array];
    for (UInt32 i = 0; i < count; i++) {
        AudioDeviceID dev = devices[i];
        if (!deviceHasOutputStreams(dev)) continue;
        NSString *uid = copyDeviceStringProperty(dev, kAudioDevicePropertyDeviceUID);
        NSString *name = copyDeviceStringProperty(dev, kAudioObjectPropertyName);
        if (uid.length == 0 || name.length == 0) continue;
        // Hide our own temporary private aggregate tap devices.
        if ([name hasPrefix:@"Interview Assist Tap"]) continue;
        [list addObject:@{
            @"uid": uid,
            @"name": name,
            @"default": @(dev == defaultID),
        }];
    }
    free(devices);
    NSData *json = [NSJSONSerialization dataWithJSONObject:list options:0 error:nil];
    if (!json || json.length == 0 || json.length > capacity) return 0;
    memcpy(outJson, json.bytes, json.length);
    return json.length;
}

// ============================================================================
// Core Audio system output tap (never opens the microphone)
// ============================================================================

@interface IATapSession : NSObject
@property(nonatomic, assign) AudioObjectID tapID;
@property(nonatomic, assign) AudioDeviceID aggregateID;
@property(nonatomic, assign) AudioDeviceID watchedDeviceID;
@property(nonatomic, copy) NSString *watchedDeviceName;
@property(nonatomic, assign) BOOL followsDefault;
@property(nonatomic, assign) AudioDeviceIOProcID ioProcID;
@property(nonatomic, assign) double sampleRate;
@property(nonatomic, assign) uint32_t channels;
@property(nonatomic, assign) void *context;
@property(nonatomic, assign) IAAudioPCMCallback onPCM;
@property(nonatomic, assign) IAAudioEventCallback onEvent;
@property(nonatomic, assign) IAAudioReleaseCallback releaseContext;
@property(nonatomic, assign) BOOL aliveListenerInstalled;
@property(nonatomic, assign) BOOL defaultListenerInstalled;
@property(nonatomic, assign) BOOL lostReported;
@property(nonatomic, copy) AudioObjectPropertyListenerBlock aliveListener;
@property(nonatomic, copy) AudioObjectPropertyListenerBlock defaultListener;
@end

@implementation IATapSession

- (void)reportDeviceLost:(NSString *)name {
    if (self.lostReported) return;
    self.lostReported = YES;
    if (self.onEvent != NULL) {
        const char *cName = (name ?: @"Selected output").UTF8String;
        self.onEvent(self.context, IA_AUDIO_EVENT_DEVICE_LOST, cName);
    }
}

- (void)teardown {
    if (self.aliveListenerInstalled && self.watchedDeviceID != kAudioObjectUnknown && self.aliveListener != nil) {
        AudioObjectPropertyAddress addr = {
            kAudioDevicePropertyDeviceIsAlive,
            kAudioObjectPropertyScopeGlobal,
            kAudioObjectPropertyElementMain,
        };
        AudioObjectRemovePropertyListenerBlock(self.watchedDeviceID, &addr, dispatch_get_main_queue(), self.aliveListener);
        self.aliveListenerInstalled = NO;
    }
    if (self.defaultListenerInstalled && self.defaultListener != nil) {
        AudioObjectPropertyAddress addr = {
            kAudioHardwarePropertyDefaultOutputDevice,
            kAudioObjectPropertyScopeGlobal,
            kAudioObjectPropertyElementMain,
        };
        AudioObjectRemovePropertyListenerBlock(kAudioObjectSystemObject, &addr, dispatch_get_main_queue(), self.defaultListener);
        self.defaultListenerInstalled = NO;
    }
    if (self.aggregateID != kAudioObjectUnknown) {
        if (self.ioProcID != NULL) {
            AudioDeviceStop(self.aggregateID, self.ioProcID);
            AudioDeviceDestroyIOProcID(self.aggregateID, self.ioProcID);
            self.ioProcID = NULL;
        }
        AudioHardwareDestroyAggregateDevice(self.aggregateID);
        self.aggregateID = kAudioObjectUnknown;
    }
    if (self.tapID != kAudioObjectUnknown) {
        if (@available(macOS 14.2, *)) {
            AudioHardwareDestroyProcessTap(self.tapID);
        }
        self.tapID = kAudioObjectUnknown;
    }
    if (self.releaseContext != NULL && self.context != NULL) {
        self.releaseContext(self.context);
        self.context = NULL;
    }
}

@end

static IATapSession *gActiveTap = nil;

void ia_audio_stop_tap(void) {
    if (gActiveTap != nil) {
        [gActiveTap teardown];
        gActiveTap = nil;
    }
}

int32_t ia_audio_start_tap(const char *deviceUIDCStr, void *context,
                           IAAudioPCMCallback onPCM, IAAudioEventCallback onEvent,
                           IAAudioReleaseCallback releaseContext) {
    ia_audio_stop_tap();

    if (@available(macOS 14.2, *)) {
        NSString *requestedUID = (deviceUIDCStr != NULL && deviceUIDCStr[0] != '\0')
            ? [NSString stringWithUTF8String:deviceUIDCStr]
            : nil;

        BOOL followsDefault = (requestedUID.length == 0);
        AudioDeviceID targetDevice = followsDefault
            ? defaultOutputDeviceID()
            : deviceIDForUID(requestedUID);

        if (targetDevice == kAudioObjectUnknown || !deviceIsAlive(targetDevice)) {
            if (releaseContext != NULL && context != NULL) releaseContext(context);
            return IA_ERR_UNAVAILABLE;
        }

        NSString *targetName = copyDeviceStringProperty(targetDevice, kAudioObjectPropertyName) ?: @"System output";
        AudioObjectID selfProc = ownProcessObjectID();
        NSArray<NSNumber *> *excluded = (selfProc != kAudioObjectUnknown) ? @[@(selfProc)] : @[];

        CATapDescription *desc = nil;
        if (followsDefault) {
            desc = [[CATapDescription alloc] initMonoGlobalTapButExcludeProcesses:excluded];
        } else {
            desc = [[CATapDescription alloc] initExcludingProcesses:excluded
                                                       andDeviceUID:requestedUID
                                                         withStream:0];
            desc.mono = YES;
            desc.mixdown = YES;
        }
        desc.name = @"Interview Assist";
        desc.UUID = [NSUUID UUID];
        desc.privateTap = YES;
        desc.muteBehavior = CATapUnmuted;

        AudioObjectID tapID = kAudioObjectUnknown;
        OSStatus status = AudioHardwareCreateProcessTap(desc, &tapID);
        if (status != noErr || tapID == kAudioObjectUnknown) {
            if (releaseContext != NULL && context != NULL) releaseContext(context);
            // macOS reports permission denials or unauthorized tap creation as non-zero OSStatus.
            if (status == 'perm' || status == kAudioHardwareIllegalOperationError) {
                return IA_ERR_PERMISSION;
            }
            return IA_ERR_UNAVAILABLE;
        }

        NSString *tapUID = desc.UUID.UUIDString;
        NSString *aggUID = [NSUUID UUID].UUIDString;
        NSDictionary *aggDesc = @{
            @kAudioAggregateDeviceNameKey: @"Interview Assist Tap",
            @kAudioAggregateDeviceUIDKey: aggUID,
            @kAudioAggregateDeviceIsPrivateKey: @YES,
            @kAudioAggregateDeviceTapAutoStartKey: @YES,
            @kAudioAggregateDeviceTapListKey: @[
                @{
                    @kAudioSubTapUIDKey: tapUID,
                    @kAudioSubTapDriftCompensationKey: @YES,
                }
            ],
        };

        AudioDeviceID aggID = kAudioObjectUnknown;
        status = AudioHardwareCreateAggregateDevice((__bridge CFDictionaryRef)aggDesc, &aggID);
        if (status != noErr || aggID == kAudioObjectUnknown) {
            AudioHardwareDestroyProcessTap(tapID);
            if (releaseContext != NULL && context != NULL) releaseContext(context);
            return IA_ERR_UNAVAILABLE;
        }

        AudioStreamBasicDescription fmt = {0};
        UInt32 fmtSize = sizeof(fmt);
        AudioObjectPropertyAddress fmtAddr = {
            kAudioDevicePropertyStreamFormat,
            kAudioDevicePropertyScopeInput,
            kAudioObjectPropertyElementMain,
        };
        status = AudioObjectGetPropertyData(aggID, &fmtAddr, 0, NULL, &fmtSize, &fmt);
        double sampleRate = (status == noErr && fmt.mSampleRate > 0) ? fmt.mSampleRate : 48000.0;
        uint32_t channels = (status == noErr && fmt.mChannelsPerFrame > 0) ? fmt.mChannelsPerFrame : 1;

        IATapSession *session = [IATapSession new];
        session.tapID = tapID;
        session.aggregateID = aggID;
        session.watchedDeviceID = targetDevice;
        session.watchedDeviceName = targetName;
        session.followsDefault = followsDefault;
        session.sampleRate = sampleRate;
        session.channels = channels;
        session.context = context;
        session.onPCM = onPCM;
        session.onEvent = onEvent;
        session.releaseContext = releaseContext;

        __weak IATapSession *weakSession = session;
        AudioDeviceIOProcID ioProcID = NULL;
        status = AudioDeviceCreateIOProcIDWithBlock(
            &ioProcID, aggID, NULL,
            ^(const AudioTimeStamp *inNow __unused,
              const AudioBufferList *inInputData,
              const AudioTimeStamp *inInputTime __unused,
              AudioBufferList *outOutputData __unused,
              const AudioTimeStamp *inOutputTime __unused) {
                IATapSession *s = weakSession;
                if (s == nil || s.onPCM == NULL || inInputData == NULL || inInputData->mNumberBuffers == 0) {
                    return;
                }
                const AudioBuffer *buf = &inInputData->mBuffers[0];
                if (buf->mData == NULL || buf->mDataByteSize == 0) return;
                uint32_t ch = buf->mNumberChannels > 0 ? buf->mNumberChannels : s.channels;
                uint32_t floatCount = buf->mDataByteSize / sizeof(float);
                uint32_t frames = ch > 0 ? floatCount / ch : 0;
                if (frames == 0) return;
                s.onPCM(s.context, (const float *)buf->mData, frames, ch, s.sampleRate);
            });

        if (status != noErr || ioProcID == NULL) {
            [session teardown];
            return IA_ERR_UNAVAILABLE;
        }
        session.ioProcID = ioProcID;

        status = AudioDeviceStart(aggID, ioProcID);
        if (status != noErr) {
            [session teardown];
            return IA_ERR_UNAVAILABLE;
        }

        // Watch selected device for removal/disconnect without silently switching.
        AudioObjectPropertyAddress aliveAddr = {
            kAudioDevicePropertyDeviceIsAlive,
            kAudioObjectPropertyScopeGlobal,
            kAudioObjectPropertyElementMain,
        };
        session.aliveListener = ^(UInt32 inNumberAddresses __unused, const AudioObjectPropertyAddress *inAddresses __unused) {
            IATapSession *s = weakSession;
            if (s == nil) return;
            if (!deviceIsAlive(s.watchedDeviceID)) {
                [s reportDeviceLost:s.watchedDeviceName];
            }
        };
        if (AudioObjectAddPropertyListenerBlock(targetDevice, &aliveAddr, dispatch_get_main_queue(), session.aliveListener) == noErr) {
            session.aliveListenerInstalled = YES;
        }

        // If following default output and the default changes away, notify without silently switching.
        if (followsDefault) {
            AudioObjectPropertyAddress defAddr = {
                kAudioHardwarePropertyDefaultOutputDevice,
                kAudioObjectPropertyScopeGlobal,
                kAudioObjectPropertyElementMain,
            };
            session.defaultListener = ^(UInt32 inNumberAddresses __unused, const AudioObjectPropertyAddress *inAddresses __unused) {
                IATapSession *s = weakSession;
                if (s == nil) return;
                AudioDeviceID current = defaultOutputDeviceID();
                if (current != s.watchedDeviceID) {
                    [s reportDeviceLost:s.watchedDeviceName];
                }
            };
            if (AudioObjectAddPropertyListenerBlock(kAudioObjectSystemObject, &defAddr, dispatch_get_main_queue(), session.defaultListener) == noErr) {
                session.defaultListenerInstalled = YES;
            }
        }

        gActiveTap = session;
        return IA_ERR_OK;
    }

    if (releaseContext != NULL && context != NULL) releaseContext(context);
    return IA_ERR_UNAVAILABLE;
}

// ============================================================================
// Global Hotkey (Carbon RegisterEventHotKey: zero Accessibility prompt, no focus steal)
// ============================================================================

static EventHandlerRef gHotKeyHandler = NULL;
static EventHotKeyRef gHotKeyRef = NULL;
static UInt32 gHotKeyIDCounter = 1;
static void *gHotKeyContext = NULL;
static IAHotkeyEventCallback gHotKeyCallback = NULL;
static IAHotkeyReleaseCallback gHotKeyRelease = NULL;
static BOOL gHotKeyConfigured = NO;
static uint32_t gCurrentKeyCode = 0;
static uint32_t gCurrentModifiers = 0;

static UInt32 carbonModifiersFromMask(uint32_t mask) {
    UInt32 mods = 0;
    if (mask & (1u << 0)) mods |= shiftKey;
    if (mask & (1u << 1)) mods |= controlKey;
    if (mask & (1u << 2)) mods |= optionKey;
    if (mask & (1u << 3)) mods |= cmdKey;
    return mods;
}

static OSStatus hotKeyEventHandler(EventHandlerCallRef next __unused, EventRef event, void *userData __unused) {
    EventHotKeyID hkID;
    OSStatus err = GetEventParameter(event, kEventParamDirectObject, typeEventHotKeyID,
                                     NULL, sizeof(hkID), NULL, &hkID);
    if (err != noErr) return err;
    if (hkID.signature != 'IAST') return eventNotHandledErr;
    UInt32 kind = GetEventKind(event);
    if (gHotKeyCallback != NULL) {
        if (kind == kEventHotKeyPressed) {
            gHotKeyCallback(gHotKeyContext, IA_HOTKEY_DOWN);
        } else if (kind == kEventHotKeyReleased) {
            gHotKeyCallback(gHotKeyContext, IA_HOTKEY_UP);
        }
    }
    return noErr;
}

void ia_hotkey_install(void *context, IAHotkeyEventCallback onEvent, IAHotkeyReleaseCallback release) {
    if (gHotKeyRelease != NULL && gHotKeyContext != NULL) {
        gHotKeyRelease(gHotKeyContext);
    }
    gHotKeyContext = context;
    gHotKeyCallback = onEvent;
    gHotKeyRelease = release;

    if (gHotKeyHandler == NULL) {
        EventTypeSpec specs[2] = {
            { kEventClassKeyboard, kEventHotKeyPressed },
            { kEventClassKeyboard, kEventHotKeyReleased },
        };
        InstallApplicationEventHandler(hotKeyEventHandler, 2, specs, NULL, &gHotKeyHandler);
    }
}

void ia_hotkey_clear(void) {
    if (gHotKeyRef != NULL) {
        UnregisterEventHotKey(gHotKeyRef);
        gHotKeyRef = NULL;
    }
    gHotKeyConfigured = NO;
}

int32_t ia_hotkey_set(bool enabled, uint32_t keyCode, uint32_t modifiers) {
    if (!enabled) {
        ia_hotkey_clear();
        return IA_ERR_OK;
    }
    if (gHotKeyConfigured && gCurrentKeyCode == keyCode && gCurrentModifiers == modifiers) {
        return IA_ERR_OK;
    }

    // Register the new binding BEFORE removing the old one so conflicts keep the working shortcut.
    EventHotKeyID newID = { 'IAST', ++gHotKeyIDCounter };
    EventHotKeyRef newRef = NULL;
    OSStatus status = RegisterEventHotKey(keyCode, carbonModifiersFromMask(modifiers), newID,
                                          GetApplicationEventTarget(), 0, &newRef);
    if (status == eventHotKeyExistsErr) {
        return IA_ERR_CONFLICT;
    }
    if (status != noErr || newRef == NULL) {
        return IA_ERR_UNAVAILABLE;
    }
    if (gHotKeyRef != NULL) {
        UnregisterEventHotKey(gHotKeyRef);
    }
    gHotKeyRef = newRef;
    gCurrentKeyCode = keyCode;
    gCurrentModifiers = modifiers;
    gHotKeyConfigured = YES;
    return IA_ERR_OK;
}
