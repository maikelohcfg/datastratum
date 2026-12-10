// Reuse only the owned process, picker and AX primitives from SQLite file acceptance.
#define SQLITE_FILE_UI_ENTRY sharedSqliteFileMain
#include "macos-sqlite-file-ui.m"

static NSArray *catalogObjectNames(void) {
    NSMutableArray *result = [NSMutableArray array];
    matches(^BOOL(AXUIElementRef e) {
        if ([role(e) isEqualToString:@"AXButton"]) {
            for (NSString *name in names(e)) if ([name hasPrefix:@"Inspect "]) { [result addObject:name]; break; }
        }
        return NO;
    }, NO);
    return result;
}

static NSString *normalizedLabel(NSString *label) {
    return [label containsString:@" · 2 spaces at character "] ?
        [label stringByReplacingOccurrencesOfString:@"  " withString:@" "] : label;
}

static void sqliteRows(NSNumber *count, NSArray *expected) {
    __block NSString *actual = nil;
    @try {
        await(@"SQLite column definitions in native table cells", ^id {
            id table = lookup(@"Column definitions", @"AXTable", NO);
            if (!table) return nil;
            NSArray *rows = attribute((__bridge AXUIElementRef)table, kAXRowsAttribute);
            NSUInteger size = count.unsignedIntegerValue;
            if (rows.count != size && rows.count != size+1) return nil;
            for (NSArray *values in expected) {
                NSUInteger index = ([values[0] integerValue]-1) % 50 + rows.count - size;
                NSArray *cells = attribute((__bridge AXUIElementRef)rows[index], kAXChildrenAttribute);
                if (cells.count != values.count) return nil;
                for (NSUInteger i=0; i<values.count; i++) {
                    actual = keyText(cells[i]);
                    if (![actual isEqualToString:values[i]]) return nil;
                }
            }
            return @YES;
        });
    } @catch (NSException *e) {
        if (actual) fprintf(stderr,"Last inspected fixture cell: %s\n", actual.UTF8String);
        @throw e;
    }
}

static NSString *compactText(NSString *value) {
    return [[value componentsSeparatedByCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet] componentsJoinedByString:@""];
}

static void openCatalogReceipt(NSString *name) {
    NSString *file = [name stringByAppendingString:@" Open"];
    id control = await(@"SQLite receipt or Explorer file", ^id {
        return lookup(@"Browse objects", @"AXButton", NO) ?: lookup(@"Connection details", @"AXButton", NO) ?:
            lookup(@"Connection", @"AXRadioButton", NO) ?: lookup(@"Connection", @"AXTabButton", NO) ?:
            lookup(file, @"AXButton", NO) ?: lookup(name, @"AXButton", NO);
    });
    AXUIElementRef element = (__bridge AXUIElementRef)control;
    if (named(element, @"Browse objects", NO)) return;
    if (named(element, file, NO) || named(element, name, NO)) {
        if (![attribute(element, kAXExpandedAttribute) boolValue]) press(control);
        control = waitName(@"Connection details", @"AXButton", NO);
    }
    press(control);
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc != 3 || !AXIsProcessTrusted()) return 2;
        NSString *binary = @(argv[1]), *root = @(argv[2]);
        @try {
            require([root.lastPathComponent hasPrefix:@"ds-catalog-"], @"Expected a disposable SQLite catalog.");
            sqliteLaunch(binary, root);
            for (NSArray *action in keyRecipe(root, @"steps.json")) {
                NSString *op = action[0];
                step([action componentsJoinedByString:@" "]);
                if ([op isEqualToString:@"press"]) press(mongoControl(action[1]));
                else if ([op isEqualToString:@"spaced"]) {
                    id control = await(action[1], ^id { return lookup(action[1],@"AXButton",NO) ?: lookup(normalizedLabel(action[1]),@"AXButton",NO); });
                    press(control);
                } else if ([op isEqualToString:@"cell-labels"]) {
                    id table = waitName(@"Column definitions",@"AXTable",NO);
                    for (NSString *value in [action subarrayWithRange:NSMakeRange(1,action.count-1)]) {
                        require(within(@[table], ^BOOL(AXUIElementRef e) { return named(e,value,NO) || named(e,normalizedLabel(value),NO); }, YES).count > 0,
                                @"The column name or declared type lost its significant whitespace in Accessibility.");
                    }
                }
                else if ([op isEqualToString:@"pick"]) chooseFixture(@"Choose file…",action[1],@"open",root);
                else if ([op isEqualToString:@"text"]) waitName(action[1],nil,NO);
                else if ([op isEqualToString:@"receipt"]) openCatalogReceipt(action[1]);
                else if ([op isEqualToString:@"objects"]) {
                    NSArray *actual = catalogObjectNames(), *expected = action[1];
                    require(actual.count == expected.count, @"The catalog object count changed.");
                    for (NSUInteger i = 0; i<expected.count; i++) {
                        require([normalizedLabel(actual[i]) isEqual:normalizedLabel(expected[i])],
                                @"The accessible catalog object page differs from the independent SQLite list.");
                    }
                } else if ([op isEqualToString:@"rows"]) sqliteRows(action[1],action[2]);
                else if ([op isEqualToString:@"facts"]) {
                    id detail = waitName(@"Object structure",nil,NO);
                    NSString *text = compactText(keyText(detail));
                    for (NSArray *pair in action[1])
                        require([text containsString:compactText([pair componentsJoinedByString:@""])], @"The selected table's flags did not match SQLite.");
                } else if ([op isEqualToString:@"withdrawn"]) {
                    require(!lookup(@"Column definitions",@"AXTable",NO) && catalogObjectNames().count == 0,
                            @"The UI retained an object or column from an invalidated source.");
                } else if ([op isEqualToString:@"observe"]) databaseCheckpoint(root,action[1]);
                else if ([op isEqualToString:@"screenshot"]) screenshot([root stringByAppendingPathComponent:@"catalog.png"]);
                else require(NO,@"Unknown SQLite catalog acceptance step.");
            }
        } @catch (NSException *error) {
            fprintf(stderr,"Catalog acceptance failed at %s: %s\n",stage.UTF8String,error.reason.UTF8String);
            if (!inSystemPicker) dumpWindow();
            closeProduct(); return 1;
        }
        closeProduct(); return 0;
    }
}
