#import <AppKit/AppKit.h>
#import <CoreText/CoreText.h>
#import <objc/runtime.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef void (*IAAction)(void *, uint32_t);
typedef void (*IARelease)(void *);
enum { IAEscape = 0, IAScreenChanged = 1, IASubmit = 2, IATextChanged = 3, IAShortcutRecorded = 4, IASettings = 10 };
enum {
    IAEditorComposer = 0,
    IAEditorBaseUrl = 1,
    IAEditorModel = 2,
    IAEditorKey = 3,
    IAEditorPrompt = 4,
    IAEditorSessionHeader = 5,
    IAEditorSpeechUrl = 6,
    IAEditorSpeechKey = 7,
    IAEditorLanguageHint = 8,
    IAEditorCount = 9,
};

@class IAPanelBridge;

@interface IAButton : NSButton
@property(nonatomic, weak) IAPanelBridge *bridge;
@end

@interface IAEditorTextView : NSTextView
@property(nonatomic, weak) IAPanelBridge *bridge;
@property(nonatomic, strong) NSUndoManager *localUndoManager;
@property(nonatomic, copy) NSString *placeholder;
- (BOOL)handleEditingShortcut:(NSEvent *)event;
@end

@interface IADraftView : IAEditorTextView
@property(nonatomic, assign) BOOL allowsReturn;
@end

@interface IAPromptView : IAEditorTextView
@end

@interface IATextFrame : NSView
@property(nonatomic, weak) NSTextView *editor;
@end

@interface IASingleLineField : NSTextField
@end

@interface IASecureField : NSSecureTextField
@end

@interface IALineCell : NSTextFieldCell
@end

@interface IASecureCell : NSSecureTextFieldCell
@end

typedef NS_OPTIONS(NSUInteger, IAResizeEdge) {
    IAResizeTop = 1 << 0,
    IAResizeLeft = 1 << 1,
    IAResizeBottom = 1 << 2,
    IAResizeRight = 1 << 3,
};

@interface IAResizeRim : NSView
@property(nonatomic, assign) IAResizeEdge resizeEdges;
@property(nonatomic, assign) BOOL resizingAllowed;
@property(nonatomic, assign) BOOL moving;
@property(nonatomic, assign) NSRect dragArea;
@property(nonatomic, assign) NSPoint startPointer;
@property(nonatomic, assign) NSRect startFrame;
@end

@interface IAPanelBridge : NSObject <NSTextFieldDelegate>
@property(nonatomic, weak) NSView *view;
@property(nonatomic, strong) NSMutableDictionary<NSNumber *, IAButton *> *buttons;
@property(nonatomic, strong) NSMutableArray<NSView *> *editorViews;
@property(nonatomic, strong) NSMutableArray<NSView *> *editorInputs;
@property(nonatomic, strong) NSMutableArray<NSNumber *> *editorVisibility;
@property(nonatomic, strong) IATextFrame *draftFrame;
@property(nonatomic, strong) IADraftView *draft;
@property(nonatomic, strong) IATextFrame *promptFrame;
@property(nonatomic, strong) IAPromptView *prompt;
@property(nonatomic, strong) NSFont *editorFont;
@property(nonatomic, strong) IAResizeRim *resizeRim;
@property(nonatomic, copy) NSArray<NSView *> *keyViews;
@property(nonatomic, assign) void *context;
@property(nonatomic, assign) IAAction action;
@property(nonatomic, assign) IARelease releaseContext;
@property(nonatomic, assign) BOOL settingText;
@property(nonatomic, assign) BOOL recordingShortcut;
@property(nonatomic, assign) BOOL hasRecordedShortcut;
@property(nonatomic, assign) uint32_t recordedKeyCode;
@property(nonatomic, assign) uint32_t recordedModifiers;
@property(nonatomic, strong) id shortcutMonitor;
- (void)dispatch:(uint32_t)code;
- (void)rebuildKeyLoop;
- (void)moveFocusFrom:(NSView *)view backwards:(BOOL)backwards;
- (void)invalidateFocus;
- (void)installShortcutMonitor;
- (void)clearUndoForEditor:(NSText *)editor field:(NSTextField *)field;
- (NSTextField *)addFieldForEditor:(uint32_t)editor secure:(BOOL)secure label:(NSString *)label;
- (BOOL)isFocusOnInput:(NSView *)input;
- (NSView *)focusTargetForTopLevelView:(NSView *)view;
- (BOOL)handleFieldShortcut:(NSEvent *)event editor:(NSTextView *)editor field:(NSTextField *)field;
@end

static const char bridgeKey;

static NSFont *draftFont(const uint8_t *bytes, size_t length) {
    CGDataProviderRef provider = CGDataProviderCreateWithData(NULL, bytes, length, NULL);
    CGFontRef font = CGFontCreateWithDataProvider(provider);
    CGDataProviderRelease(provider);
    if (!font) return [NSFont monospacedSystemFontOfSize:12 weight:NSFontWeightRegular];

    NSFont *draft = CFBridgingRelease(CTFontCreateWithGraphicsFont(font, 12, NULL, NULL));
    CGFontRelease(font);
    return draft;
}

static NSColor *panelInk(CGFloat opacity) {
    return [NSColor colorWithName:nil dynamicProvider:^NSColor *(NSAppearance *appearance) {
        NSAppearanceName name = [appearance bestMatchFromAppearancesWithNames:
            @[NSAppearanceNameAqua, NSAppearanceNameDarkAqua]];
        BOOL dark = [name isEqualToString:NSAppearanceNameDarkAqua];
        return [NSColor colorWithWhite:dark ? 0.84 : 0.18 alpha:opacity];
    }];
}

static void drawFocus(NSRect bounds) {
    [panelInk(0.52) set];
    NSFrameRectWithWidth(NSInsetRect(bounds, 1, 1), 1);
}

static void clearMarkedText(NSTextView *textView) {
    if (![textView hasMarkedText]) return;
    [textView.inputContext discardMarkedText];
    [textView unmarkText];
}

static void configureMultiline(IAEditorTextView *text, NSFont *font) {
    text.editable = YES;
    text.selectable = YES;
    text.richText = NO;
    text.importsGraphics = NO;
    text.allowsUndo = YES;
    text.drawsBackground = NO;
    text.font = font;
    text.textColor = panelInk(1);
    text.insertionPointColor = panelInk(0.72);
    text.selectedTextAttributes = @{
        NSForegroundColorAttributeName: text.textColor,
        NSBackgroundColorAttributeName: panelInk(0.25),
    };
    text.textContainerInset = NSMakeSize(6, 2);
    text.textContainer.lineFragmentPadding = 0;
    text.textContainer.widthTracksTextView = YES;
    text.horizontallyResizable = NO;
    text.verticallyResizable = YES;
    text.autoresizingMask = NSViewWidthSizable;
    text.automaticQuoteSubstitutionEnabled = NO;
    text.automaticDashSubstitutionEnabled = NO;
    text.automaticTextReplacementEnabled = NO;
    text.automaticSpellingCorrectionEnabled = NO;
    text.continuousSpellCheckingEnabled = NO;
    text.automaticTextCompletionEnabled = NO;
}

static NSScrollView *addMultilineScroll(IATextFrame *frame) {
    NSScrollView *scroll = [[NSScrollView alloc] initWithFrame:NSMakeRect(2, 2, 1, 1)];
    scroll.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    scroll.drawsBackground = NO;
    scroll.borderType = NSNoBorder;
    scroll.hasVerticalScroller = YES;
    scroll.autohidesScrollers = YES;
    scroll.scrollerStyle = NSScrollerStyleOverlay;
    scroll.horizontalScrollElasticity = NSScrollElasticityNone;
    if (@available(macOS 14, *)) {
        frame.clipsToBounds = YES;
        scroll.contentView.clipsToBounds = YES;
    } else {
        frame.wantsLayer = YES;
        frame.layer.masksToBounds = YES;
        scroll.contentView.wantsLayer = YES;
        scroll.contentView.layer.masksToBounds = YES;
    }
    [frame addSubview:scroll];
    return scroll;
}

static void fitMultilineEditor(NSTextView *editor) {
    NSScrollView *scroll = editor.enclosingScrollView;
    if (scroll == nil) return;
    NSSize content = scroll.contentSize;
    editor.minSize = NSMakeSize(0, content.height);
    if (NSHeight(editor.frame) < content.height) {
        [editor setFrameSize:NSMakeSize(content.width, content.height)];
    }
}

static NSRect fieldTextFrame(NSRect rect) {
    if (NSWidth(rect) <= 12) return rect;
    return NSInsetRect(rect, 6, 0);
}

static void configureLineCell(NSTextFieldCell *cell, NSFont *font) {
    cell.font = font;
    cell.textColor = panelInk(1);
    cell.backgroundColor = NSColor.clearColor;
    cell.drawsBackground = NO;
    cell.bezeled = NO;
    cell.bordered = NO;
    cell.editable = YES;
    cell.selectable = YES;
    cell.scrollable = YES;
    cell.wraps = NO;
    cell.usesSingleLineMode = YES;
    cell.lineBreakMode = NSLineBreakByClipping;
    cell.allowsUndo = YES;
    cell.sendsActionOnEndEditing = NO;
    cell.focusRingType = NSFocusRingTypeNone;
    cell.placeholderString = nil;
}

@implementation IALineCell

- (NSRect)drawingRectForBounds:(NSRect)rect {
    return [super drawingRectForBounds:fieldTextFrame(rect)];
}

- (void)editWithFrame:(NSRect)rect inView:(NSView *)controlView editor:(NSText *)textObj
             delegate:(id)delegate event:(NSEvent *)event {
    [super editWithFrame:fieldTextFrame(rect) inView:controlView editor:textObj
                delegate:delegate event:event];
}

- (void)selectWithFrame:(NSRect)rect inView:(NSView *)controlView editor:(NSText *)textObj
               delegate:(id)delegate start:(NSInteger)selStart length:(NSInteger)selLength {
    [super selectWithFrame:fieldTextFrame(rect) inView:controlView editor:textObj
                  delegate:delegate start:selStart length:selLength];
}

@end

@implementation IASecureCell

- (NSRect)drawingRectForBounds:(NSRect)rect {
    return [super drawingRectForBounds:fieldTextFrame(rect)];
}

- (void)editWithFrame:(NSRect)rect inView:(NSView *)controlView editor:(NSText *)textObj
             delegate:(id)delegate event:(NSEvent *)event {
    [super editWithFrame:fieldTextFrame(rect) inView:controlView editor:textObj
                delegate:delegate event:event];
}

- (void)selectWithFrame:(NSRect)rect inView:(NSView *)controlView editor:(NSText *)textObj
               delegate:(id)delegate start:(NSInteger)selStart length:(NSInteger)selLength {
    [super selectWithFrame:fieldTextFrame(rect) inView:controlView editor:textObj
                  delegate:delegate start:selStart length:selLength];
}

@end

@implementation IASingleLineField

- (BOOL)acceptsFirstMouse:(NSEvent *)event { return YES; }
- (BOOL)needsPanelToBecomeKey { return YES; }

- (void)mouseDown:(NSEvent *)event {
    NSWindow *window = self.window;
    if (!window.isKeyWindow) [window makeKeyWindow];
    [window makeFirstResponder:self];
    [super mouseDown:event];
}

- (void)drawRect:(NSRect)dirtyRect {
    [super drawRect:dirtyRect];
    if (self.window.isKeyWindow &&
        (self.window.firstResponder == self || self.currentEditor != nil)) {
        drawFocus(self.bounds);
    }
}

@end

@implementation IASecureField

- (BOOL)acceptsFirstMouse:(NSEvent *)event { return YES; }
- (BOOL)needsPanelToBecomeKey { return YES; }

- (void)mouseDown:(NSEvent *)event {
    NSWindow *window = self.window;
    if (!window.isKeyWindow) [window makeKeyWindow];
    [window makeFirstResponder:self];
    [super mouseDown:event];
}

- (void)drawRect:(NSRect)dirtyRect {
    [super drawRect:dirtyRect];
    if (self.window.isKeyWindow &&
        (self.window.firstResponder == self || self.currentEditor != nil)) {
        drawFocus(self.bounds);
    }
}

@end

@implementation IAButton

- (BOOL)acceptsFirstMouse:(NSEvent *)event { return YES; }
- (BOOL)acceptsFirstResponder { return self.enabled; }
- (BOOL)needsPanelToBecomeKey { return self.tag == IASettings; }
- (BOOL)isAccessibilityElement { return YES; }
- (NSString *)accessibilityRole { return NSAccessibilityButtonRole; }
- (NSArray *)accessibilityChildren { return @[]; }

- (BOOL)accessibilityPerformPress {
    if (!self.enabled || self.hidden) return NO;
    [self performClick:self];
    return YES;
}

- (void)drawRect:(NSRect)dirtyRect {
    if (self.highlighted || (self.window.isKeyWindow && self.window.firstResponder == self)) {
        drawFocus(self.bounds);
    }
}

- (void)highlight:(BOOL)highlight {
    [super highlight:highlight];
    self.needsDisplay = YES;
}

- (BOOL)becomeFirstResponder {
    self.needsDisplay = YES;
    return [super becomeFirstResponder];
}

- (BOOL)resignFirstResponder {
    self.needsDisplay = YES;
    return [super resignFirstResponder];
}

- (void)keyDown:(NSEvent *)event {
    if (event.keyCode == 53) {
        [self.bridge dispatch:IAEscape];
    } else if (event.keyCode == 48) {
        [self.bridge moveFocusFrom:self backwards:(event.modifierFlags & NSEventModifierFlagShift) != 0];
    } else if (event.keyCode == 49 || event.keyCode == 36 || event.keyCode == 76) {
        if (!event.isARepeat) [self performClick:self];
    } else {
        [super keyDown:event];
    }
}

- (void)resetCursorRects {
    [super resetCursorRects];
    if (self.enabled) [self addCursorRect:self.bounds cursor:NSCursor.pointingHandCursor];
}

@end

@implementation IAEditorTextView

- (BOOL)acceptsFirstMouse:(NSEvent *)event { return YES; }
- (BOOL)needsPanelToBecomeKey { return YES; }

- (NSUndoManager *)undoManager {
    if (self.localUndoManager == nil) self.localUndoManager = [[NSUndoManager alloc] init];
    return self.localUndoManager;
}

- (void)mouseDown:(NSEvent *)event {
    [self.window makeFirstResponder:self];
    if (!self.window.isKeyWindow) [self.window makeKeyWindow];
    [super mouseDown:event];
}

- (BOOL)becomeFirstResponder {
    BOOL accepted = [super becomeFirstResponder];
    [self.bridge invalidateFocus];
    return accepted;
}

- (BOOL)resignFirstResponder {
    BOOL accepted = [super resignFirstResponder];
    [self.bridge invalidateFocus];
    return accepted;
}

- (void)didChangeText {
    [super didChangeText];
    self.needsDisplay = YES;
}

- (NSPoint)textContainerOrigin {
    NSPoint origin = [super textContainerOrigin];
    NSFont *font = self.font;
    NSTextContainer *container = self.textContainer;
    if (!font || !container) return origin;

    NSLayoutManager *layout = self.layoutManager;
    CGFloat textHeight = MAX([layout defaultLineHeightForFont:font],
                             NSMaxY([layout usedRectForTextContainer:container]));
    if (layout.extraLineFragmentTextContainer == container) {
        textHeight = MAX(textHeight, NSMaxY(layout.extraLineFragmentRect));
    }
    origin.y = MAX(origin.y, floor((NSHeight(self.bounds) - textHeight) / 2));
    return origin;
}

- (void)drawRect:(NSRect)dirtyRect {
    [super drawRect:dirtyRect];
    if (self.placeholder.length == 0) return;
    if (self.string.length == 0 &&
        !(self.window.isKeyWindow && self.window.firstResponder == self)) {
        NSDictionary *attributes = @{
            NSFontAttributeName: self.font,
            NSForegroundColorAttributeName: panelInk(0.58),
        };
        [self.placeholder drawAtPoint:self.textContainerOrigin withAttributes:attributes];
    }
}

- (BOOL)handleEditingShortcut:(NSEvent *)event {
    if (self.window.firstResponder != self) return NO;
    NSEventModifierFlags modifiers = event.modifierFlags &
        (NSEventModifierFlagCommand | NSEventModifierFlagShift |
         NSEventModifierFlagOption | NSEventModifierFlagControl);
    NSString *key = event.charactersIgnoringModifiers.lowercaseString;
    if (modifiers == (NSEventModifierFlagCommand | NSEventModifierFlagShift) &&
        [key isEqualToString:@"z"]) {
        [self.undoManager redo];
        return YES;
    }
    if (modifiers != NSEventModifierFlagCommand) return NO;
    if ([key isEqualToString:@"a"]) [self selectAll:self];
    else if ([key isEqualToString:@"c"]) [self copy:self];
    else if ([key isEqualToString:@"x"]) [self cut:self];
    else if ([key isEqualToString:@"v"]) [self paste:self];
    else if ([key isEqualToString:@"z"]) [self.undoManager undo];
    else return NO;
    return YES;
}

- (BOOL)performKeyEquivalent:(NSEvent *)event {
    return [self handleEditingShortcut:event] || [super performKeyEquivalent:event];
}

- (void)keyDown:(NSEvent *)event {
    if ([self handleEditingShortcut:event]) return;
    [super keyDown:event];
}

- (void)insertTab:(id)sender { [self.bridge moveFocusFrom:self backwards:NO]; }
- (void)insertBacktab:(id)sender { [self.bridge moveFocusFrom:self backwards:YES]; }
- (void)cancelOperation:(id)sender {
    if ([self hasMarkedText]) return;
    [self.bridge dispatch:IAEscape];
}

@end

@implementation IADraftView

- (void)didChangeText {
    [super didChangeText];
    if (!self.bridge.settingText) [self.bridge dispatch:IATextChanged];
}

- (void)keyDown:(NSEvent *)event {
    if ([self handleEditingShortcut:event]) return;
    if (event.keyCode == 36 || event.keyCode == 76) {
        if ([self hasMarkedText]) {
            self.allowsReturn = NO;
            [super keyDown:event];
            return;
        }
        NSEventModifierFlags modifiers = event.modifierFlags &
            (NSEventModifierFlagCommand | NSEventModifierFlagShift |
             NSEventModifierFlagOption | NSEventModifierFlagControl);
        if (modifiers == 0) {
            if (!event.isARepeat) [self.bridge dispatch:IASubmit];
            return;
        }
        if (modifiers == NSEventModifierFlagShift) {
            self.allowsReturn = YES;
            [super keyDown:event];
            self.allowsReturn = NO;
            return;
        }
        [super keyDown:event];
        return;
    }
    [super keyDown:event];
}

- (void)insertNewline:(id)sender {
    if (self.allowsReturn || [self hasMarkedText]) [super insertNewline:sender];
}

- (void)insertLineBreak:(id)sender { [self insertNewline:sender]; }
- (void)insertParagraphSeparator:(id)sender { [self insertNewline:sender]; }
- (void)insertNewlineIgnoringFieldEditor:(id)sender { [self insertNewline:sender]; }

@end

@implementation IAPromptView
@end

@implementation IATextFrame

- (BOOL)acceptsFirstMouse:(NSEvent *)event { return YES; }
- (BOOL)needsPanelToBecomeKey { return YES; }

- (NSView *)hitTest:(NSPoint)point {
    NSView *target = [super hitTest:point];
    if ([target isKindOfClass:NSClipView.class] || [target isKindOfClass:NSScrollView.class]) return self;
    return target;
}

- (void)mouseDown:(NSEvent *)event { [self.editor mouseDown:event]; }

- (void)drawRect:(NSRect)dirtyRect {
    if (self.window.isKeyWindow && self.window.firstResponder == self.editor) {
        drawFocus(self.bounds);
    }
}

@end

static const CGFloat resizeBorder = 7;
static const CGFloat resizeCorner = 12;

@implementation IAResizeRim

- (IAResizeEdge)edgesAt:(NSPoint)point {
    if (!self.resizingAllowed) return 0;
    CGFloat width = NSWidth(self.bounds);
    CGFloat height = NSHeight(self.bounds);
    IAResizeEdge corner = 0;
    if (point.x < resizeCorner) corner |= IAResizeLeft;
    if (point.x >= width - resizeCorner) corner |= IAResizeRight;
    if (point.y < resizeCorner && corner) return corner | IAResizeBottom;
    if (point.y >= height - resizeCorner && corner) return corner | IAResizeTop;
    if (point.x < resizeBorder) return IAResizeLeft;
    if (point.x >= width - resizeBorder) return IAResizeRight;
    if (point.y < resizeBorder) return IAResizeBottom;
    if (point.y >= height - resizeBorder) return IAResizeTop;
    return 0;
}

- (NSView *)hitTest:(NSPoint)point {
    if (![super hitTest:point]) return nil;
    NSPoint local = [self convertPoint:point fromView:self.superview];
    return [self edgesAt:local] != 0 || NSPointInRect(local, self.dragArea) ? self : nil;
}

- (BOOL)acceptsFirstMouse:(NSEvent *)event { return YES; }
- (BOOL)needsPanelToBecomeKey { return NO; }

- (void)addCursorRect:(NSRect)rect forEdges:(IAResizeEdge)edges {
    NSCursor *cursor;
    if (@available(macOS 15, *)) {
        cursor = [NSCursor frameResizeCursorFromPosition:(NSCursorFrameResizePosition)edges
                                           inDirections:NSCursorFrameResizeDirectionsAll];
    } else {
        cursor = edges & (IAResizeLeft | IAResizeRight)
            ? NSCursor.resizeLeftRightCursor : NSCursor.resizeUpDownCursor;
    }
    [self addCursorRect:rect cursor:cursor];
}

- (void)resetCursorRects {
    [self addCursorRect:self.dragArea cursor:NSCursor.openHandCursor];
    if (!self.resizingAllowed) return;
    CGFloat w = NSWidth(self.bounds);
    CGFloat h = NSHeight(self.bounds);
    CGFloat b = resizeBorder;
    CGFloat c = resizeCorner;
    [self addCursorRect:NSMakeRect(0, c, b, h - 2 * c) forEdges:IAResizeLeft];
    [self addCursorRect:NSMakeRect(w - b, c, b, h - 2 * c) forEdges:IAResizeRight];
    [self addCursorRect:NSMakeRect(c, 0, w - 2 * c, b) forEdges:IAResizeBottom];
    [self addCursorRect:NSMakeRect(c, h - b, w - 2 * c, b) forEdges:IAResizeTop];
    [self addCursorRect:NSMakeRect(0, 0, c, c) forEdges:IAResizeBottom | IAResizeLeft];
    [self addCursorRect:NSMakeRect(w - c, 0, c, c) forEdges:IAResizeBottom | IAResizeRight];
    [self addCursorRect:NSMakeRect(0, h - c, c, c) forEdges:IAResizeTop | IAResizeLeft];
    [self addCursorRect:NSMakeRect(w - c, h - c, c, c) forEdges:IAResizeTop | IAResizeRight];
}

- (void)mouseDown:(NSEvent *)event {
    NSPoint point = [self convertPoint:event.locationInWindow fromView:nil];
    self.resizeEdges = [self edgesAt:point];
    self.moving = self.resizeEdges == 0 && NSPointInRect(point, self.dragArea);
    self.startPointer = [self.window convertPointToScreen:event.locationInWindow];
    self.startFrame = self.window.frame;
}

- (void)mouseDragged:(NSEvent *)event {
    IAResizeEdge edges = self.resizeEdges;
    if (edges == 0 && !self.moving) return;
    NSWindow *window = self.window;
    NSRect frame = self.startFrame;
    NSPoint pointer = [window convertPointToScreen:event.locationInWindow];
    CGFloat dx = pointer.x - self.startPointer.x;
    CGFloat dy = pointer.y - self.startPointer.y;
    if (self.moving) {
        [window setFrameOrigin:NSMakePoint(frame.origin.x + dx, frame.origin.y + dy)];
        return;
    }
    NSSize minimum = window.contentMinSize;
    if (edges & IAResizeLeft) {
        frame.size.width = MAX(minimum.width, frame.size.width - dx);
        frame.origin.x = NSMaxX(self.startFrame) - frame.size.width;
    } else if (edges & IAResizeRight) {
        frame.size.width = MAX(minimum.width, frame.size.width + dx);
    }
    if (edges & IAResizeBottom) {
        frame.size.height = MAX(minimum.height, frame.size.height - dy);
        frame.origin.y = NSMaxY(self.startFrame) - frame.size.height;
    } else if (edges & IAResizeTop) {
        frame.size.height = MAX(minimum.height, frame.size.height + dy);
    }
    if (!NSEqualRects(window.frame, frame)) [window setFrame:frame display:YES];
}

- (void)mouseUp:(NSEvent *)event {
    self.resizeEdges = 0;
    self.moving = NO;
}

@end

@implementation IAPanelBridge

- (void)dealloc {
    if (self.shortcutMonitor != nil) {
        [NSEvent removeMonitor:self.shortcutMonitor];
        self.shortcutMonitor = nil;
    }
    [NSNotificationCenter.defaultCenter removeObserver:self];
    if (self.releaseContext != NULL) self.releaseContext(self.context);
}

- (void)dispatch:(uint32_t)code {
    if (self.action != NULL) self.action(self.context, code);
}

- (void)buttonPressed:(IAButton *)button {
    if (button.tag == IASettings) {
        [button.window makeFirstResponder:button];
        if (!button.window.isKeyWindow) [button.window makeKeyWindow];
    }
    [self dispatch:(uint32_t)button.tag];
}

- (void)screensChanged:(NSNotification *)notification {
    [self dispatch:IAScreenChanged];
}

- (void)keyWindowChanged:(NSNotification *)notification {
    [self invalidateFocus];
}

- (void)invalidateFocus {
    self.draftFrame.needsDisplay = YES;
    self.draft.needsDisplay = YES;
    self.promptFrame.needsDisplay = YES;
    self.prompt.needsDisplay = YES;
    for (NSUInteger i = 0; i < IAEditorCount; i++) {
        NSView *top = self.editorViews[i];
        if ([top isKindOfClass:NSView.class]) top.needsDisplay = YES;
        NSView *input = self.editorInputs[i];
        if ([input isKindOfClass:NSView.class]) {
            input.needsDisplay = YES;
            if ([input isKindOfClass:NSTextField.class]) {
                NSText *editor = ((NSTextField *)input).currentEditor;
                if (editor != nil) editor.needsDisplay = YES;
            }
        }
    }
    for (IAButton *button in self.buttons.allValues) {
        button.needsDisplay = YES;
    }
}

- (NSView *)focusTargetForTopLevelView:(NSView *)view {
    for (NSUInteger i = 0; i < IAEditorCount; i++) {
        if (self.editorViews[i] == view) return self.editorInputs[i];
    }
    return view;
}

- (void)rebuildKeyLoop {
    NSMutableArray<NSView *> *ordered = [NSMutableArray array];
    for (IAButton *button in self.buttons.allValues) {
        if (button.enabled && !button.hidden) [ordered addObject:button];
    }
    for (NSUInteger i = 0; i < IAEditorCount; i++) {
        NSView *top = self.editorViews[i];
        if (![top isKindOfClass:NSView.class]) continue;
        if (![self.editorVisibility[i] boolValue]) continue;
        [ordered addObject:top];
    }
    BOOL flipped = self.view.isFlipped;
    [ordered sortUsingComparator:^NSComparisonResult(NSView *a, NSView *b) {
        CGFloat aTop = floor((flipped ? NSMinY(a.frame) : -NSMaxY(a.frame)) / 4);
        CGFloat bTop = floor((flipped ? NSMinY(b.frame) : -NSMaxY(b.frame)) / 4);
        if (aTop != bTop) return aTop < bTop ? NSOrderedAscending : NSOrderedDescending;
        if (NSMinX(a.frame) < NSMinX(b.frame)) return NSOrderedAscending;
        if (NSMinX(a.frame) > NSMinX(b.frame)) return NSOrderedDescending;
        return NSOrderedSame;
    }];

    NSMutableArray<NSView *> *keyViews = [NSMutableArray arrayWithCapacity:ordered.count];
    NSView *previous = self.view;
    for (NSView *view in ordered) {
        NSView *stop = [self focusTargetForTopLevelView:view];
        if (![stop isKindOfClass:NSView.class]) stop = view;
        [keyViews addObject:stop];
        previous.nextKeyView = stop;
        previous = stop;
    }
    previous.nextKeyView = keyViews.firstObject;
    self.keyViews = keyViews;
}

- (void)moveFocusFrom:(NSView *)view backwards:(BOOL)backwards {
    NSUInteger count = self.keyViews.count;
    if (count == 0) return;
    NSUInteger index = [self.keyViews indexOfObjectIdenticalTo:view];
    NSUInteger next = index == NSNotFound ? 0 : (index + (backwards ? count - 1 : 1)) % count;
    [self.view.window makeFirstResponder:self.keyViews[next]];
}

- (BOOL)isFocusOnInput:(NSView *)input {
    NSWindow *window = self.view.window;
    if (window == nil) return NO;
    NSResponder *first = window.firstResponder;
    if (first == input) return YES;
    if ([input isKindOfClass:NSTextField.class]) {
        NSText *editor = ((NSTextField *)input).currentEditor;
        if (editor != nil && first == editor) return YES;
        if ([first isKindOfClass:NSTextView.class] &&
            (id)((NSTextView *)first).delegate == (id)input) return YES;
    }
    return NO;
}

- (void)clearUndoForEditor:(NSText *)editor field:(NSTextField *)field {
    NSMutableArray *targets = [NSMutableArray array];
    if (editor != nil) {
        [targets addObject:editor];
        if ([editor isKindOfClass:NSTextView.class] &&
            ((NSTextView *)editor).textStorage != nil) {
            [targets addObject:((NSTextView *)editor).textStorage];
        }
    }
    if (field != nil) {
        [targets addObject:field];
        if (field.cell != nil) [targets addObject:field.cell];
    }

    NSMutableArray<NSUndoManager *> *managers = [NSMutableArray array];
    if (editor.undoManager != nil) [managers addObject:editor.undoManager];
    NSWindow *window = self.view.window;
    if (window != nil) {
        if (window.undoManager != nil) [managers addObject:window.undoManager];
        if (field != nil) {
            NSText *fieldEditor = [window fieldEditor:NO forObject:field];
            if (fieldEditor != nil) {
                if (fieldEditor.undoManager != nil) [managers addObject:fieldEditor.undoManager];
                [targets addObject:fieldEditor];
                if ([fieldEditor isKindOfClass:NSTextView.class] &&
                    ((NSTextView *)fieldEditor).textStorage != nil) {
                    [targets addObject:((NSTextView *)fieldEditor).textStorage];
                }
            }
        }
    }
    for (NSUndoManager *undo in managers) {
        for (id target in targets) [undo removeAllActionsWithTarget:target];
    }
}

- (void)installShortcutMonitor {
    if (self.shortcutMonitor != nil) return;
    __weak IAPanelBridge *weak = self;
    self.shortcutMonitor = [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskKeyDown
        handler:^NSEvent *(NSEvent *event) {
            IAPanelBridge *bridge = weak;
            if (bridge == nil || event.window == nil || !event.window.isKeyWindow) return event;
            if (bridge.recordingShortcut) {
                if (event.isARepeat) return nil;
                if (event.keyCode == 53) {
                    bridge.recordingShortcut = NO;
                    [bridge dispatch:IAEscape];
                    return nil;
                }
                NSEventModifierFlags flags = event.modifierFlags &
                    (NSEventModifierFlagShift | NSEventModifierFlagControl |
                     NSEventModifierFlagOption | NSEventModifierFlagCommand);
                uint32_t mask = 0;
                if (flags & NSEventModifierFlagShift) mask |= (1u << 0);
                if (flags & NSEventModifierFlagControl) mask |= (1u << 1);
                if (flags & NSEventModifierFlagOption) mask |= (1u << 2);
                if (flags & NSEventModifierFlagCommand) mask |= (1u << 3);
                // Ignore bare modifier keys or unmodified non-function keys.
                BOOL isFn = (event.keyCode >= 96 && event.keyCode <= 122);
                if (mask == 0 && !isFn) return nil;
                bridge.recordedKeyCode = (uint32_t)event.keyCode;
                bridge.recordedModifiers = mask;
                bridge.hasRecordedShortcut = YES;
                bridge.recordingShortcut = NO;
                [bridge dispatch:IAShortcutRecorded];
                return nil;
            }
            NSResponder *first = event.window.firstResponder;
            if (![first isKindOfClass:NSTextView.class]) return event;
            NSTextView *editor = (NSTextView *)first;
            id target = editor.delegate;
            if (![target isKindOfClass:NSTextField.class]) return event;
            NSTextField *field = (NSTextField *)target;
            if ((id)field.delegate != (id)bridge) return event;
            return [bridge handleFieldShortcut:event editor:editor field:field] ? nil : event;
        }];
}

- (BOOL)handleFieldShortcut:(NSEvent *)event editor:(NSTextView *)editor field:(NSTextField *)field {
    NSEventModifierFlags modifiers = event.modifierFlags &
        (NSEventModifierFlagCommand | NSEventModifierFlagShift |
         NSEventModifierFlagOption | NSEventModifierFlagControl);
    NSString *key = event.charactersIgnoringModifiers.lowercaseString;
    if (modifiers == (NSEventModifierFlagCommand | NSEventModifierFlagShift) &&
        [key isEqualToString:@"z"]) {
        [editor.undoManager redo];
        return YES;
    }
    if (modifiers != NSEventModifierFlagCommand) return NO;
    BOOL secure = [field isKindOfClass:IASecureField.class];
    if ([key isEqualToString:@"a"]) [editor selectAll:nil];
    else if ([key isEqualToString:@"c"]) {
        if (!secure) [editor copy:nil];
    } else if ([key isEqualToString:@"x"]) {
        if (!secure) [editor cut:nil];
    } else if ([key isEqualToString:@"v"]) {
        [editor paste:nil];
    } else if ([key isEqualToString:@"z"]) {
        [editor.undoManager undo];
    } else {
        return NO;
    }
    return YES;
}

- (void)controlTextDidBeginEditing:(NSNotification *)notification {
    NSTextField *field = notification.object;
    NSText *editor = field.currentEditor;
    if ([editor isKindOfClass:NSTextView.class]) {
        NSTextView *textView = (NSTextView *)editor;
        textView.automaticQuoteSubstitutionEnabled = NO;
        textView.automaticDashSubstitutionEnabled = NO;
        textView.automaticTextReplacementEnabled = NO;
        textView.automaticSpellingCorrectionEnabled = NO;
        textView.continuousSpellCheckingEnabled = NO;
        textView.automaticTextCompletionEnabled = NO;
        textView.allowsUndo = YES;
        [self clearUndoForEditor:textView field:field];
    }
    [self invalidateFocus];
}

- (void)controlTextDidEndEditing:(NSNotification *)notification {
    [self invalidateFocus];
}

- (BOOL)control:(NSControl *)control textView:(NSTextView *)textView
        doCommandBySelector:(SEL)selector {
    if (selector == @selector(insertTab:)) {
        [self moveFocusFrom:control backwards:NO];
        return YES;
    }
    if (selector == @selector(insertBacktab:)) {
        [self moveFocusFrom:control backwards:YES];
        return YES;
    }
    if (selector == @selector(cancelOperation:)) {
        if ([textView hasMarkedText]) return NO;
        [self dispatch:IAEscape];
        return YES;
    }
    if (selector == @selector(insertNewline:) ||
        selector == @selector(insertNewlineIgnoringFieldEditor:) ||
        selector == @selector(insertLineBreak:) ||
        selector == @selector(insertParagraphSeparator:)) {
        return YES;
    }
    return NO;
}

- (NSTextField *)addFieldForEditor:(uint32_t)editor secure:(BOOL)secure label:(NSString *)label {
    NSTextFieldCell *cell = secure
        ? [[IASecureCell alloc] initTextCell:@""]
        : [[IALineCell alloc] initTextCell:@""];
    configureLineCell(cell, self.editorFont);

    NSTextField *field;
    if (secure) {
        IASecureField *secureField = [[IASecureField alloc] initWithFrame:NSZeroRect];
        secureField.cell = cell;
        field = secureField;
    } else {
        IASingleLineField *lineField = [[IASingleLineField alloc] initWithFrame:NSZeroRect];
        lineField.cell = cell;
        field = lineField;
    }
    field.bezeled = NO;
    field.bordered = NO;
    field.drawsBackground = NO;
    field.backgroundColor = NSColor.clearColor;
    field.editable = YES;
    field.selectable = YES;
    field.focusRingType = NSFocusRingTypeNone;
    field.font = self.editorFont;
    field.textColor = panelInk(1);
    field.alignment = NSTextAlignmentLeft;
    field.placeholderString = nil;
    field.stringValue = @"";
    field.delegate = self;
    field.tag = (NSInteger)editor;
    field.hidden = YES;
    field.accessibilityLabel = label;
    [self.view addSubview:field];
    [self.editorViews replaceObjectAtIndex:editor withObject:field];
    [self.editorInputs replaceObjectAtIndex:editor withObject:field];
    return field;
}

@end

static IAPanelBridge *bridgeFor(NSView *view) {
    return objc_getAssociatedObject(view, &bridgeKey);
}

static NSRect layoutRect(NSView *view, double x, double y, double w, double h) {
    return NSMakeRect(x, view.isFlipped ? y : NSHeight(view.bounds) - y - h, w, h);
}

static void exportRect(NSRect rect, double *out) {
    out[0] = NSMinX(rect);
    out[1] = NSMaxY(NSScreen.screens.firstObject.frame) - NSMaxY(rect);
    out[2] = NSWidth(rect);
    out[3] = NSHeight(rect);
}

void ia_install(void *rawView, void *context, IAAction action, IARelease releaseContext,
                const uint8_t *fontBytes, size_t fontLength) {
    NSView *view = (__bridge NSView *)rawView;
    NSPanel *panel = (NSPanel *)view.window;
    IAPanelBridge *bridge = [IAPanelBridge new];
    bridge.view = view;
    bridge.context = context;
    bridge.action = action;
    bridge.releaseContext = releaseContext;
    bridge.buttons = [NSMutableDictionary dictionary];
    bridge.editorFont = draftFont(fontBytes, fontLength);
    NSMutableArray<NSView *> *editorViews = [NSMutableArray arrayWithCapacity:IAEditorCount];
    NSMutableArray<NSView *> *editorInputs = [NSMutableArray arrayWithCapacity:IAEditorCount];
    NSMutableArray<NSNumber *> *editorVisibility = [NSMutableArray arrayWithCapacity:IAEditorCount];
    for (NSUInteger i = 0; i < IAEditorCount; i++) {
        [editorViews addObject:(NSView *)[NSNull null]];
        [editorInputs addObject:(NSView *)[NSNull null]];
        [editorVisibility addObject:@NO];
    }
    bridge.editorViews = editorViews;
    bridge.editorInputs = editorInputs;
    bridge.editorVisibility = editorVisibility;
    objc_setAssociatedObject(view, &bridgeKey, bridge, OBJC_ASSOCIATION_RETAIN_NONATOMIC);

    // Defer changes that can synchronously enter GPUI's window delegate.
    dispatch_async(dispatch_get_main_queue(), ^{
        // GPUI creates a nonactivating NSPanel. Keep that style bit for its lifetime.
        panel.styleMask = NSWindowStyleMaskNonactivatingPanel;
        panel.floatingPanel = YES;
        panel.hidesOnDeactivate = NO;
        panel.becomesKeyOnlyIfNeeded = YES;
        panel.movable = YES;
        panel.movableByWindowBackground = NO;
        panel.level = NSFloatingWindowLevel;
        panel.title = @"Interview Assist";
        panel.hasShadow = NO;
        panel.acceptsMouseMovedEvents = YES;
        NSWindowCollectionBehavior collection = NSWindowCollectionBehaviorCanJoinAllSpaces |
            NSWindowCollectionBehaviorFullScreenAuxiliary |
            NSWindowCollectionBehaviorFullScreenDisallowsTiling |
            NSWindowCollectionBehaviorIgnoresCycle;
        if (@available(macOS 13, *)) collection |= NSWindowCollectionBehaviorCanJoinAllApplications;
        panel.collectionBehavior = collection;
    });

    IATextFrame *draftFrame = [[IATextFrame alloc] initWithFrame:NSZeroRect];
    draftFrame.hidden = YES;
    [view addSubview:draftFrame];
    bridge.draftFrame = draftFrame;

    NSScrollView *draftScroll = addMultilineScroll(draftFrame);
    IADraftView *draft = [[IADraftView alloc] initWithFrame:NSMakeRect(0, 0, 1, 1)];
    draft.bridge = bridge;
    draft.placeholder = @"Write a draft…";
    draft.accessibilityLabel = @"Draft";
    configureMultiline(draft, bridge.editorFont);
    draftScroll.documentView = draft;
    bridge.draft = draft;
    draftFrame.editor = draft;
    [editorViews replaceObjectAtIndex:IAEditorComposer withObject:draftFrame];
    [editorInputs replaceObjectAtIndex:IAEditorComposer withObject:draft];

    IATextFrame *promptFrame = [[IATextFrame alloc] initWithFrame:NSZeroRect];
    promptFrame.hidden = YES;
    [view addSubview:promptFrame];
    bridge.promptFrame = promptFrame;

    NSScrollView *promptScroll = addMultilineScroll(promptFrame);
    IAPromptView *prompt = [[IAPromptView alloc] initWithFrame:NSMakeRect(0, 0, 1, 1)];
    prompt.bridge = bridge;
    prompt.placeholder = @"";
    prompt.accessibilityLabel = @"System prompt";
    configureMultiline(prompt, bridge.editorFont);
    promptScroll.documentView = prompt;
    bridge.prompt = prompt;
    promptFrame.editor = prompt;
    [editorViews replaceObjectAtIndex:IAEditorPrompt withObject:promptFrame];
    [editorInputs replaceObjectAtIndex:IAEditorPrompt withObject:prompt];

    [bridge addFieldForEditor:IAEditorBaseUrl secure:NO label:@"Base URL"];
    [bridge addFieldForEditor:IAEditorModel secure:NO label:@"Model ID"];
    [bridge addFieldForEditor:IAEditorKey secure:YES label:@"API key"];
    [bridge addFieldForEditor:IAEditorSessionHeader secure:NO label:@"Session header"];
    [bridge addFieldForEditor:IAEditorSpeechUrl secure:NO label:@"Speech endpoint URL"];
    [bridge addFieldForEditor:IAEditorSpeechKey secure:YES label:@"Speech API key"];
    [bridge addFieldForEditor:IAEditorLanguageHint secure:NO label:@"Language hint"];

    IAResizeRim *rim = [[IAResizeRim alloc] initWithFrame:view.bounds];
    rim.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    [view addSubview:rim];
    bridge.resizeRim = rim;

    panel.autorecalculatesKeyViewLoop = NO;
    [bridge rebuildKeyLoop];
    [bridge installShortcutMonitor];
    NSNotificationCenter *notifications = NSNotificationCenter.defaultCenter;
    [notifications addObserver:bridge selector:@selector(screensChanged:)
                           name:NSApplicationDidChangeScreenParametersNotification object:nil];
    [notifications addObserver:bridge selector:@selector(keyWindowChanged:)
                           name:NSWindowDidBecomeKeyNotification object:panel];
    [notifications addObserver:bridge selector:@selector(keyWindowChanged:)
                           name:NSWindowDidResignKeyNotification object:panel];
}

void ia_show(void *rawView) {
    NSView *view = (__bridge NSView *)rawView;
    NSWindow *window = view.window;
    dispatch_async(dispatch_get_main_queue(), ^{
        [window orderFrontRegardless];
    });
}

void ia_set_stealth(void *rawView, bool stealth) {
    NSWindow *window = ((__bridge NSView *)rawView).window;
    dispatch_async(dispatch_get_main_queue(), ^{
        NSApplicationActivationPolicy policy = stealth
            ? NSApplicationActivationPolicyAccessory : NSApplicationActivationPolicyRegular;
        if (NSApp.activationPolicy != policy) [NSApp setActivationPolicy:policy];
        // Changing the activation policy can reset the sharing type, so apply it afterwards.
        // ScreenCaptureKit-based capture on macOS 15+ may ignore NSWindowSharingNone.
        window.sharingType = stealth ? NSWindowSharingNone : NSWindowSharingReadOnly;
    });
}

void ia_editor(void *rawView, uint32_t editorIndex, bool visible, double x, double y, double w,
               double h) {
    NSView *view = (__bridge NSView *)rawView;
    IAPanelBridge *bridge = bridgeFor(view);
    if (bridge == nil || editorIndex >= IAEditorCount) return;
    NSView *top = bridge.editorViews[editorIndex];
    NSView *input = bridge.editorInputs[editorIndex];
    if (![top isKindOfClass:NSView.class] || ![input isKindOfClass:NSView.class]) return;
    BOOL wasVisible = [bridge.editorVisibility[editorIndex] boolValue];
    BOOL visibilityChanged = wasVisible != visible;
    if (!visible && [bridge isFocusOnInput:input]) {
        if ([input isKindOfClass:NSTextField.class]) {
            NSTextField *field = (NSTextField *)input;
            NSText *active = field.currentEditor;
            if (active != nil && ![active.string isEqualToString:field.stringValue]) {
                field.stringValue = active.string ?: @"";
            }
        }
        if (view.window != nil) [view.window makeFirstResponder:view];
    }
    BOOL loopChanged = visibilityChanged;
    if (visible) {
        NSRect rect = layoutRect(view, x, y, w, h);
        if (!NSEqualRects(top.frame, rect)) {
            top.frame = rect;
            loopChanged = YES;
        }
        if (top == bridge.draftFrame) fitMultilineEditor(bridge.draft);
        else if (top == bridge.promptFrame) fitMultilineEditor(bridge.prompt);
    }
    if (visibilityChanged) {
        top.hidden = !visible;
        [bridge.editorVisibility replaceObjectAtIndex:editorIndex withObject:@(visible)];
    }
    if (loopChanged) [bridge rebuildKeyLoop];
}

static NSString *editorString(IAPanelBridge *bridge, uint32_t editorIndex) {
    if (editorIndex >= IAEditorCount) return nil;
    if (editorIndex == IAEditorComposer) return bridge.draft.string ?: @"";
    if (editorIndex == IAEditorPrompt) return bridge.prompt.string ?: @"";
    NSView *input = bridge.editorInputs[editorIndex];
    if (![input isKindOfClass:NSTextField.class]) return nil;
    NSTextField *field = (NSTextField *)input;
    NSText *active = field.currentEditor;
    if (active != nil) return active.string ?: @"";
    return field.stringValue ?: @"";
}

size_t ia_editor_text(void *rawView, uint32_t editorIndex, uint8_t *out, size_t capacity) {
    NSView *view = (__bridge NSView *)rawView;
    IAPanelBridge *bridge = bridgeFor(view);
    if (bridge == nil) return 0;
    NSString *text = editorString(bridge, editorIndex);
    if (text == nil) return 0;
    NSData *data = [text dataUsingEncoding:NSUTF8StringEncoding];
    if (data == nil) {
        data = [text dataUsingEncoding:NSUTF8StringEncoding allowLossyConversion:YES];
    }
    if (data == nil) return 0;
    size_t length = data.length;
    if (out == NULL || capacity == 0) return length;
    size_t copied = length < capacity ? length : capacity;
    if (copied > 0) memcpy(out, data.bytes, copied);
    return copied;
}

static void setMultilineText(IAPanelBridge *bridge, NSTextView *editor, NSString *text) {
    clearMarkedText(editor);
    [editor breakUndoCoalescing];
    bridge.settingText = YES;
    [bridge clearUndoForEditor:editor field:nil];
    [editor setString:text];
    [editor setSelectedRange:NSMakeRange(text.length, 0)];
    [editor scrollRangeToVisible:NSMakeRange(text.length, 0)];
    [bridge clearUndoForEditor:editor field:nil];
    bridge.settingText = NO;
    editor.needsDisplay = YES;
}

static void setFieldText(IAPanelBridge *bridge, NSTextField *field, NSString *text) {
    NSText *editor = field.currentEditor;
    if ([editor isKindOfClass:NSTextView.class]) clearMarkedText((NSTextView *)editor);
    bridge.settingText = YES;
    [bridge clearUndoForEditor:editor field:field];
    field.stringValue = text;
    if (editor != nil) {
        if (![editor.string isEqualToString:text]) editor.string = text;
        editor.selectedRange = NSMakeRange(text.length, 0);
    }
    [bridge clearUndoForEditor:editor field:field];
    bridge.settingText = NO;
    field.needsDisplay = YES;
    if (editor != nil) editor.needsDisplay = YES;
}

void ia_set_editor_text(void *rawView, uint32_t editorIndex, const uint8_t *bytes, size_t length) {
    NSView *view = (__bridge NSView *)rawView;
    IAPanelBridge *bridge = bridgeFor(view);
    if (bridge == nil || editorIndex >= IAEditorCount) return;
    NSString *text = nil;
    if (length == 0) {
        text = @"";
    } else if (bytes != NULL) {
        text = [[NSString alloc] initWithBytes:bytes length:length encoding:NSUTF8StringEncoding];
    }
    if (text == nil) return;
    if (editorIndex == IAEditorComposer) {
        setMultilineText(bridge, bridge.draft, text);
    } else if (editorIndex == IAEditorPrompt) {
        setMultilineText(bridge, bridge.prompt, text);
    } else {
        NSView *input = bridge.editorInputs[editorIndex];
        if (![input isKindOfClass:NSTextField.class]) return;
        setFieldText(bridge, (NSTextField *)input, text);
    }
    [bridge invalidateFocus];
}

bool ia_composer_is_composing(void *rawView) {
    NSView *view = (__bridge NSView *)rawView;
    IAPanelBridge *bridge = bridgeFor(view);
    IADraftView *draft = bridge.draft;
    return draft != nil && [draft hasMarkedText];
}

void ia_button(void *rawView, uint32_t code, bool visible, bool enabled, const char *label,
               const char *tip, double x, double y, double w, double h) {
    NSView *view = (__bridge NSView *)rawView;
    IAPanelBridge *bridge = bridgeFor(view);
    IAButton *button = bridge.buttons[@(code)];
    if (!button && !visible) return;
    if (!button) {
        button = [[IAButton alloc] initWithFrame:NSZeroRect];
        button.bridge = bridge;
        button.hidden = YES;
        button.bordered = NO;
        button.title = @"";
        [button setButtonType:NSButtonTypeMomentaryPushIn];
        button.focusRingType = NSFocusRingTypeNone;
        button.target = bridge;
        button.action = @selector(buttonPressed:);
        button.tag = code;
        [view addSubview:button];
        bridge.buttons[@(code)] = button;
    }
    bool loopChanged = button.hidden == visible || button.enabled != enabled;
    if ((!visible || !enabled) && view.window.firstResponder == button) {
        [view.window makeFirstResponder:view];
    }
    if (visible) {
        NSRect rect = layoutRect(view, x, y, w, h);
        if (!NSEqualRects(button.frame, rect)) {
            button.frame = rect;
            loopChanged = YES;
        }
        NSString *name = label ? [NSString stringWithUTF8String:label] : nil;
        NSString *hint = tip ? [NSString stringWithUTF8String:tip] : nil;
        if (![button.accessibilityLabel isEqualToString:name]) button.accessibilityLabel = name;
        if (![button.toolTip isEqualToString:hint]) {
            button.toolTip = hint;
            button.accessibilityHelp = hint;
        }
    }
    if (button.enabled != enabled) button.enabled = enabled;
    if (button.hidden == visible) button.hidden = !visible;
    if (loopChanged) [bridge rebuildKeyLoop];
}

void ia_focus(void *rawView, uint32_t code) {
    NSView *view = (__bridge NSView *)rawView;
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!view.window.isKeyWindow) return;
        if (code == 0) {
            [view.window makeFirstResponder:view];
            return;
        }
        IAButton *button = bridgeFor(view).buttons[@(code)];
        if (button && button.enabled && !button.hidden) [view.window makeFirstResponder:button];
    });
}

void ia_drag_region(void *rawView, double x, double y, double w, double h) {
    NSView *view = (__bridge NSView *)rawView;
    IAResizeRim *rim = bridgeFor(view).resizeRim;
    NSRect rect = [rim convertRect:layoutRect(view, x, y, w, h) fromView:view];
    if (NSEqualRects(rect, rim.dragArea)) return;
    rim.dragArea = rect;
    [view.window invalidateCursorRectsForView:rim];
}

void ia_set_frame(void *rawView, double x, double y, double w, double h, bool collapsed) {
    NSView *view = (__bridge NSView *)rawView;
    NSWindow *window = view.window;
    IAResizeRim *rim = bridgeFor(view).resizeRim;
    dispatch_async(dispatch_get_main_queue(), ^{
        window.contentMaxSize = NSMakeSize(CGFLOAT_MAX, CGFLOAT_MAX);
        window.contentMinSize = NSMakeSize(320, collapsed ? h : 200);
        if (collapsed) window.contentMaxSize = NSMakeSize(CGFLOAT_MAX, h);
        rim.resizingAllowed = !collapsed;
        [window invalidateCursorRectsForView:rim];
        CGFloat top = NSMaxY(NSScreen.screens.firstObject.frame);
        NSRect rect = NSMakeRect(x, top - y - h, w, h);
        if (!NSEqualRects(window.frame, rect)) [window setFrame:rect display:YES];
    });
}

bool ia_frame(void *rawView, double *out) {
    NSView *view = (__bridge NSView *)rawView;
    NSWindow *window = view.window;
    if (window == nil || NSScreen.screens.count == 0) return false;
    exportRect(window.frame, out);
    return true;
}

bool ia_screen(void *rawView, uint32_t display, uint32_t *actual, double *out) {
    NSView *view = (__bridge NSView *)rawView;
    NSArray<NSScreen *> *screens = NSScreen.screens;
    NSScreen *screen = nil;
    for (NSScreen *candidate in screens) {
        NSNumber *number = candidate.deviceDescription[@"NSScreenNumber"];
        if (display != 0 && number.unsignedIntValue == display) {
            screen = candidate;
            break;
        }
    }
    screen = screen ?: view.window.screen;
    if (!screen && !view) {
        NSPoint cursor = NSEvent.mouseLocation;
        for (NSScreen *candidate in screens) {
            if (NSPointInRect(cursor, candidate.frame)) {
                screen = candidate;
                break;
            }
        }
    }
    screen = screen ?: NSScreen.mainScreen ?: screens.firstObject;
    if (!screen) return false;
    *actual = [screen.deviceDescription[@"NSScreenNumber"] unsignedIntValue];
    exportRect(screen.visibleFrame, out);
    return true;
}

void ia_record_shortcut(void *rawView, bool active) {
    NSView *view = (__bridge NSView *)rawView;
    IAPanelBridge *bridge = bridgeFor(view);
    if (bridge == nil) return;
    bridge.recordingShortcut = active;
    if (active) {
        bridge.hasRecordedShortcut = NO;
        if (view.window != nil && !view.window.isKeyWindow) [view.window makeKeyWindow];
    }
}

bool ia_last_recorded_shortcut(void *rawView, uint32_t *keyCode, uint32_t *modifiers) {
    NSView *view = (__bridge NSView *)rawView;
    IAPanelBridge *bridge = bridgeFor(view);
    if (bridge == nil || !bridge.hasRecordedShortcut) return false;
    *keyCode = bridge.recordedKeyCode;
    *modifiers = bridge.recordedModifiers;
    bridge.hasRecordedShortcut = NO;
    return true;
}
