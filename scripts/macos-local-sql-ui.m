// Drive the installed WebKit window through its own SQL editor, native picker and AX result grid.
#define SQLITE_FILE_UI_ENTRY sharedSqliteFileMain
#include "macos-sqlite-file-ui.m"
#include "macos-workbench-option.h"

static void focusSqlEditor(id field) {
    AXUIElementRef element = (__bridge AXUIElementRef)field;
    id axPosition = attribute(element, kAXPositionAttribute);
    id axSize = attribute(element, kAXSizeAttribute);
    CGPoint position; CGSize size;
    require(axPosition && axSize && AXValueGetValue((__bridge AXValueRef)axPosition,kAXValueCGPointType,&position)
            && AXValueGetValue((__bridge AXValueRef)axSize,kAXValueCGSizeType,&size), @"Missing native editor bounds.");
    raiseWorkbench();
    CGPoint point = CGPointMake(position.x + MAX(1,MIN(4,size.width / 2)), position.y + MAX(1,MIN(9,size.height / 2)));
    for (NSNumber *type in @[@(kCGEventLeftMouseDown),@(kCGEventLeftMouseUp)]) {
        CGEventRef event = CGEventCreateMouseEvent(NULL,type.unsignedIntValue,point,kCGMouseButtonLeft);
        CGEventPostToPid(product.processIdentifier,event);
        CFRelease(event);
    }
    focus(field);
}

static CGPoint editorPosition(id field) {
    CGPoint point = CGPointZero;
    id position = attribute((__bridge AXUIElementRef)field, kAXPositionAttribute);
    require(position && AXValueGetValue((__bridge AXValueRef)position, kAXValueCGPointType, &point), @"Missing the editor input position.");
    return point;
}

static double textBaseline(NSBitmapImageRep *image, CGRect window, CGPoint caret) {
    double scaleX = image.pixelsWide / window.size.width, scaleY = image.pixelsHigh / window.size.height;
    NSInteger left = lround((caret.x - window.origin.x + 8) * scaleX);
    NSInteger right = lround((caret.x - window.origin.x + 80) * scaleX);
    NSInteger background = lround((caret.x - window.origin.x + 145) * scaleX);
    NSInteger top = lround((caret.y - window.origin.y + 3) * scaleY);
    NSInteger bottom = lround((caret.y - window.origin.y + 21) * scaleY);
    require(left >= 0 && background < image.pixelsWide && top >= 0 && bottom < image.pixelsHigh, @"The SQL glyph sample was outside the captured window.");
    NSUInteger ink = 0;
    double sum = 0;
    for (NSInteger y = top; y < bottom; y++) {
        NSColor *paper = [[image colorAtX:background y:y] colorUsingColorSpace:NSColorSpace.deviceRGBColorSpace];
        for (NSInteger x = left; x < right; x++) {
            NSColor *pixel = [[image colorAtX:x y:y] colorUsingColorSpace:NSColorSpace.deviceRGBColorSpace];
            if (fabs(pixel.redComponent - paper.redComponent) + fabs(pixel.greenComponent - paper.greenComponent)
                + fabs(pixel.blueComponent - paper.blueComponent) > 0.65) {
                ink++;
                sum += y;
            }
        }
    }
    require(ink >= 30, @"No SQL text was painted in the caret's row.");
    return sum / ink / scaleY;
}

static void checkEditorCaret(id field, NSString *imagePath) {
    focusSqlEditor(field);
    fill(field, @"SELECT 111;\nSELECT 222;");
    waitName(@"Ln 1, Col 1", nil, NO);
    CGPoint first = editorPosition(field);
    key(125, 0);
    waitName(@"Ln 2, Col 1", nil, NO);
    CGPoint second = editorPosition(field);
    require(fabs(second.y - first.y - 24) < 2, @"The native editor input did not move to the next 24-point row.");
    CGRect window = screenshot(imagePath);
    require(!CGRectIsEmpty(window), @"Screen Recording permission is required for the caret image check.");
    NSBitmapImageRep *image = [NSBitmapImageRep imageRepWithContentsOfFile:imagePath];
    require(image != nil, @"The workbench screenshot could not be read.");
    double firstBaseline = textBaseline(image, window, first);
    double secondBaseline = textBaseline(image, window, second);
    require(fabs(secondBaseline - firstBaseline - 24) < 2, @"The painted SQL rows do not follow the caret's line spacing.");

    CGPoint endOfSecond = CGPointMake(second.x + 130, window.origin.y + secondBaseline);
    for (NSNumber *type in @[@(kCGEventLeftMouseDown),@(kCGEventLeftMouseUp)]) {
        CGEventRef event = CGEventCreateMouseEvent(NULL,type.unsignedIntValue,endOfSecond,kCGMouseButtonLeft);
        CGEventPostToPid(product.processIdentifier,event);
        CFRelease(event);
    }
    waitName(@"Ln 2, Col 12", nil, NO);
    insertLine(@" -- edited");
    require([selectedSource(field) isEqualToString:@"SELECT 111;\nSELECT 222; -- edited"], @"Clicking the painted second line must edit the second statement.");
}

static void localSqlAction(NSArray *action, NSString *root) {
    NSString *op = action[0];
    if ([op isEqualToString:@"write"]) {
        id field = mysqlTextArea(action[1]);
        focusSqlEditor(field);
        nap(.3);
        fill(field,action[2]);
    } else if ([op isEqualToString:@"caret"]) {
        checkEditorCaret(mysqlTextArea(action[1]),[root stringByAppendingPathComponent:@"caret.png"]);
    } else if ([op isEqualToString:@"source"] || [op isEqualToString:@"formatted"]) {
        NSString *value = selectedSource(mysqlTextArea(action[1]));
        if ([op isEqualToString:@"source"]) require([value isEqualToString:action[2]], @"Undo did not restore the authored SQL.");
        else require(![value isEqualToString:action[2]] && [[value componentsSeparatedByString:@"\n"] count] > 2 &&
                     [value containsString:(action.count > 3 ? action[3] : @"measurements")], @"Format did not reflow the query.");
        key(126,kCGEventFlagMaskCommand);
    } else if ([op isEqualToString:@"line"] || [op isEqualToString:@"select-lines"] || [op isEqualToString:@"partial"]) {
        focus(mysqlTextArea(action[1])); key(126,kCGEventFlagMaskCommand);
        if ([op isEqualToString:@"partial"]) {for (NSUInteger i=0; i<3; i++) key(124,kCGEventFlagMaskShift);}
        else if ([op isEqualToString:@"select-lines"]) {
            for (NSInteger i=0; i<[action[2] integerValue]; i++) key(125,kCGEventFlagMaskShift);
        } else {for (NSInteger i=1; i<[action[2] integerValue]; i++) key(125,0);}
    } else if ([op isEqualToString:@"shortcut"]) {
        focus(mysqlTextArea(action[1]));
        key(124,0);
        key(126,kCGEventFlagMaskCommand);
        mongoControl(@"Run statement");
        focus(mysqlTextArea(action[1])); key(36,kCGEventFlagMaskCommand);
    } else if ([op isEqualToString:@"count"]) {
        NSUInteger expected = [action[1] unsignedIntegerValue];
        await([NSString stringWithFormat:@"%lu completed statement receipts", (unsigned long)expected], ^id {
            id list = lookup(@"Statement results",nil,NO);
            if (!list) return nil;
            NSArray *items = within(@[list], ^BOOL(AXUIElementRef element) {
                return [@[@"AXRadioButton",@"AXTabButton"] containsObject:role(element)] && named(element,@"Statement ",YES);
            },NO);
            if (items.count != expected) return nil;
            for (NSUInteger index=0; index<expected; index++) {
                NSString *name = [NSString stringWithFormat:@"Statement %lu · Completed", (unsigned long)index+1];
                if (!named((__bridge AXUIElementRef)items[index],name,NO)) return nil;
            }
            return @YES;
        });
    } else if ([op isEqualToString:@"file-details"]) {
        sqliteFileDetails();
        waitName(action[1],nil,NO);
    } else if ([op isEqualToString:@"text"] || [op isEqualToString:@"named"]) {
        waitName(action[1],nil,NO);
    } else if ([op isEqualToString:@"press"] || [op isEqualToString:@"tab"]) {
        press(mongoControl(action[1]));
    } else if ([op isEqualToString:@"enabled"]) {
        mongoControl(action[1]);
    } else if ([op isEqualToString:@"disabled"]) {
        await(action[1], ^id {
            id control = lookup(action[1],@"AXButton",NO);
            return control && ![attribute((__bridge AXUIElementRef)control,kAXEnabledAttribute) boolValue] ? control : nil;
        });
    } else if ([op isEqualToString:@"cell"]) {
        mysqlResultCell(action[1]);
    } else if ([op isEqualToString:@"fact"]) {
        NSString *pair = [[action subarrayWithRange:NSMakeRange(1,2)] componentsJoinedByString:@""];
        await(pair,^id {
            id region = lookup(@"Execution output",nil,NO);
            if (!region) return nil;
            NSString *content = [[keyText(region) componentsSeparatedByCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet] componentsJoinedByString:@""];
            return [content containsString:[pair stringByReplacingOccurrencesOfString:@" " withString:@""]] ? @YES : nil;
        });
    } else if ([op isEqualToString:@"inspect"]) {
        focus(mysqlResultCell(action[1])); key(36,0);
        id sheet = waitName(@"Inspect value",@"AXGroup",NO);
        await(@"Exact integer in the value inspector", ^id {
            return within(@[sheet], ^BOOL(AXUIElementRef e){return named(e,action[2],NO);},YES).firstObject;
        });
    } else if ([op isEqualToString:@"table"]) {
        chooseWorkbenchOption(@"Table to preview", action[1]);
    } else if ([op isEqualToString:@"max-page-size"]) {
        chooseWorkbenchOption(@"Rows per page", @"1000");
    } else if ([op isEqualToString:@"pick"]) {
        raiseWorkbench();
        chooseFixture(@"Choose file…",action[1],@"open",root);
    }
    else if ([op isEqualToString:@"screenshot"]) screenshot([root stringByAppendingPathComponent:@"sql.png"]);
    else if ([op isEqualToString:@"observe"]) databaseCheckpoint(root,action[1]);
    else require(NO,@"Unknown local SQL proof step.");
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc != 3 || !AXIsProcessTrusted()) return 2;
        NSString *binary = @(argv[1]), *root = @(argv[2]);
        @try {
            require([root.lastPathComponent hasPrefix:@"ds-sqlite-sql-"] || [root.lastPathComponent hasPrefix:@"ds-duckdb-sql-"],
                    @"Expected a disposable local SQL fixture.");
            sqliteLaunch(binary,root);
            for (NSArray *action in keyRecipe(root,@"steps.json")) {
                step([action componentsJoinedByString:@" "]);
                localSqlAction(action,root);
            }
        } @catch (NSException *e) {
            fprintf(stderr,"Local SQL acceptance failed at %s: %s\n",stage.UTF8String,e.reason.UTF8String);
            if (!inSystemPicker) dumpWindow();
            closeProduct(); return 1;
        }
        closeProduct(); return 0;
    }
}
