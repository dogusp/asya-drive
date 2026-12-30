// The daemon's end of the connection to the extension, and what it asks the system's file provider for.
//
// It holds no decision: `mod.rs` calls it and is called back. Every callback comes once, on a queue of the system's,
// except those of a connection, which come one after the other until `closed`.

#import <FileProvider/FileProvider.h>
#import <Foundation/Foundation.h>
#import <Security/Security.h>
#import <fcntl.h>
#import <notify.h>
#import <unistd.h>

#import "AsyaDriveLink.h"

/// `text` is what was asked for, if anything; `error` is NULL when it was done. Both live as long as the call.
typedef void (*AsyaDone)(void *context, const char *_Nullable text, long code, const char *_Nullable error);
typedef void (*AsyaMessage)(void *context, const uint8_t *bytes, size_t length, int file);
typedef void (*AsyaEvent)(void *context);

/// The user turned the domain off in System Settings.
static const long AsyaTurnedOff = 1;
/// The system has no such extension of ours: it does not take its signature, or it is not registered.
static const long AsyaNoExtension = 2;

static NSFileProviderDomain *domainFor(const char *identifier, const char *name) {
    return [[NSFileProviderDomain alloc] initWithIdentifier:@(identifier) displayName:@(name)];
}

static NSFileProviderManager *_Nullable managerFor(const char *identifier) {
    return [NSFileProviderManager managerForDomain:domainFor(identifier, "")];
}

static void finish(AsyaDone done, void *context, NSString *_Nullable text, NSError *_Nullable error) {
    if (error == nil) {
        done(context, text.UTF8String, 0, NULL);
        return;
    }
    long code = 0;
    if ([error.domain isEqualToString:NSFileProviderErrorDomain]) {
        if (error.code == NSFileProviderErrorProviderNotFound || error.code == -2014 /* NSFileProviderErrorApplicationExtensionNotFound */) {
            code = AsyaNoExtension;
        } else if (error.code == -2011) {
            // NSFileProviderErrorDomainDisabled
            code = AsyaTurnedOff;
        }
    }
    // Its description can have the name of a file in it, and this goes into the log.
    NSString *said = [NSString stringWithFormat:@"%@ %ld", error.domain, (long)error.code];
    done(context, NULL, code, said.UTF8String);
}

static void noManager(AsyaDone done, void *context) {
    done(context, NULL, AsyaNoExtension, "macOS knows no file provider of this app");
}

/// Calls back with the domain macOS has by this name, or nil. (Asked for one that is not there macOS answers with an error of
/// its own only since 14.1.)
static void look(const char *identifier, void (^found)(NSFileProviderDomain *_Nullable, NSError *_Nullable)) {
    NSString *wanted = @(identifier);
    [NSFileProviderManager getDomainsWithCompletionHandler:^(NSArray<NSFileProviderDomain *> *domains,
                                                             NSError *error) {
        for (NSFileProviderDomain *one in domains) {
            if ([one.identifier isEqualToString:wanted]) {
                found(one, nil);
                return;
            }
        }
        found(nil, error);
    }];
}

/// Whether macOS has the domain: `text` is "on", or "off" while the user has not turned it on, or NULL.
void asya_fp_find(const char *identifier, void *context, AsyaDone done) {
    look(identifier, ^(NSFileProviderDomain *domain, NSError *error) {
        finish(done, context, domain == nil ? nil : domain.userEnabled ? @"on" : @"off", error);
    });
}

/// Puts a file or folder into the user's trash, and calls back before it returns.
void asya_fp_trash(const char *path, void *context, AsyaDone done) {
    @autoreleasepool {
        NSURL *url = [NSURL fileURLWithFileSystemRepresentation:path isDirectory:NO relativeToURL:nil];
        NSError *error = nil;
        if ([NSFileManager.defaultManager trashItemAtURL:url resultingItemURL:NULL error:&error]) {
            done(context, NULL, 0, NULL);
        } else {
            // Its description has the name in it.
            NSString *said = [NSString stringWithFormat:@"%@ %ld", error.domain, (long)error.code];
            done(context, NULL, 0, said.UTF8String);
        }
    }
}

/// Adds the domain, or gives it another name. `text` is where its folder is, also when the user has yet to turn it on.
void asya_fp_add(const char *identifier, const char *name, void *context, AsyaDone done) {
    NSFileProviderDomain *domain = domainFor(identifier, name);
    // What is deleted in Finder goes to the user's own Trash.
    domain.supportsSyncingTrash = NO;
    [NSFileProviderManager addDomain:domain completionHandler:^(NSError *error) {
        if (error != nil) {
            finish(done, context, nil, error);
            return;
        }
        [NSFileProviderManager getDomainsWithCompletionHandler:^(NSArray<NSFileProviderDomain *> *domains,
                                                                 NSError *listing) {
            // macOS has a new one turned off until the user chooses Enable in Finder.
            BOOL isOff = NO;
            for (NSFileProviderDomain *one in domains) {
                isOff = isOff || ([one.identifier isEqualToString:domain.identifier] && !one.userEnabled);
            }
            NSFileProviderManager *manager = [NSFileProviderManager managerForDomain:domain];
            if (listing != nil || manager == nil) {
                listing != nil ? finish(done, context, nil, listing) : noManager(done, context);
                return;
            }
            [manager getUserVisibleURLForItemIdentifier:NSFileProviderRootContainerItemIdentifier
                                      completionHandler:^(NSURL *url, NSError *problem) {
                if (isOff) {
                    done(context, url.path.UTF8String, AsyaTurnedOff, "the user has not turned it on");
                } else {
                    finish(done, context, url.path, problem);
                }
            }];
        }];
    }];
}

/// Takes the domain away. The system keeps what it could not hand to us yet, and `text` says where.
void asya_fp_remove(const char *identifier, void *context, AsyaDone done) {
    look(identifier, ^(NSFileProviderDomain *domain, NSError *problem) {
        if (domain == nil) {
            // There is none, or macOS does not say.
            finish(done, context, nil, problem);
            return;
        }
        [NSFileProviderManager removeDomain:domain
                                       mode:NSFileProviderDomainRemovalModePreserveDirtyUserData
                          completionHandler:^(NSURL *kept, NSError *error) {
            finish(done, context, kept.path, error);
        }];
    });
}

/// Waits until we were told of everything that programs did in the folder.
void asya_fp_settle(const char *identifier, void *context, AsyaDone done) {
    NSFileProviderManager *manager = managerFor(identifier);
    if (manager == nil) {
        noManager(done, context);
        return;
    }
    [manager waitForChangesOnItemsBelowItemWithIdentifier:NSFileProviderRootContainerItemIdentifier
                                        completionHandler:^(NSError *error) {
        finish(done, context, nil, error);
    }];
}

void asya_fp_evict(const char *identifier, const char *item, void *context, AsyaDone done) {
    NSFileProviderManager *manager = managerFor(identifier);
    if (manager == nil) {
        noManager(done, context);
        return;
    }
    [manager evictItemWithIdentifier:@(item) completionHandler:^(NSError *error) {
        finish(done, context, nil, error);
    }];
}

/// What nobody waits for. An error is in the log, and the next change asks again.
static void (^logged(NSString *what))(NSError *) {
    return ^(NSError *error) {
        if (error != nil) {
            NSLog(@"asya-drived: %@: %@ %ld", what, error.domain, (long)error.code);
        }
    };
}

void asya_fp_signal(const char *identifier) {
    [managerFor(identifier) signalEnumeratorForContainerItemIdentifier:NSFileProviderWorkingSetContainerItemIdentifier
                                                     completionHandler:logged(@"signal")];
}

void asya_fp_resolved(const char *identifier) {
    NSError *error = [NSError errorWithDomain:NSFileProviderErrorDomain
                                         code:NSFileProviderErrorServerUnreachable
                                     userInfo:nil];
    [managerFor(identifier) signalErrorResolved:error completionHandler:logged(@"resolved")];
}

void asya_fp_download(const char *identifier, const char *item) {
    [managerFor(identifier) requestDownloadForItemWithIdentifier:@(item)
                                                  requestedRange:NSMakeRange(NSNotFound, 0)
                                               completionHandler:logged(@"download")];
}

void asya_fp_import_again(const char *identifier) {
    [managerFor(identifier) reimportItemsBelowItemWithIdentifier:NSFileProviderRootContainerItemIdentifier
                                               completionHandler:logged(@"import")];
}

/// Calls `waiting` whenever an extension of ours was started and nobody is connected to it.
void asya_fp_when_waiting(void *context, AsyaEvent waiting) {
    int token = 0;
    notify_register_dispatch(AsyaDriveWaitingName.UTF8String, &token,
                             dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(int _) {
        waiting(context);
    });
}

/// What a program has to be to be our extension: the one in this app, by its signature.
static NSString *_Nullable requirementOfTheExtension(void) {
    NSURL *url = [NSBundle.mainBundle.builtInPlugInsURL URLByAppendingPathComponent:@"AsyaDriveFileProvider.appex"];
    SecStaticCodeRef code = NULL;
    SecRequirementRef requirement = NULL;
    CFStringRef text = NULL;
    if (url != nil && SecStaticCodeCreateWithPath((__bridge CFURLRef)url, kSecCSDefaultFlags, &code) == errSecSuccess
        && SecCodeCopyDesignatedRequirement(code, kSecCSDefaultFlags, &requirement) == errSecSuccess) {
        SecRequirementCopyString(requirement, kSecCSDefaultFlags, &text);
    }
    if (requirement != NULL) {
        CFRelease(requirement);
    }
    if (code != NULL) {
        CFRelease(code);
    }
    return CFBridgingRelease(text);
}

@interface AsyaConnection : NSObject <AsyaDriveDaemonEnd>
@property (nonatomic, nullable) NSXPCConnection *connection;
@property (nonatomic) void *context;
@property (nonatomic) AsyaMessage message;
@property (nonatomic) AsyaEvent closed;
@property (nonatomic) BOOL isOver;
@end

@implementation AsyaConnection

- (void)take:(NSData *)message file:(NSFileHandle *)file {
    int number = -1;
    if (file != nil) {
        // The handle closes its own when it goes.
        number = fcntl(file.fileDescriptor, F_DUPFD_CLOEXEC, 3);
    }
    @synchronized(self) {
        if (!self.isOver) {
            self.message(self.context, message.bytes, message.length, number);
            return;
        }
    }
    if (number >= 0) {
        close(number);
    }
}

/// Once, whoever ends it. After this the context is not used any more.
- (void)end {
    @synchronized(self) {
        if (self.isOver) {
            return;
        }
        self.isOver = YES;
    }
    // Outside the lock: whoever is told may be about to send something.
    self.closed(self.context);
    [self.connection invalidate];
}

- (void)openWith:(NSFileProviderManager *)manager protocol:(NSInteger)version {
    NSString *requirement = requirementOfTheExtension();
    if (requirement == nil) {
        NSLog(@"asya-drived: the extension's signature cannot be read");
        [self end];
        return;
    }
    [manager getServiceWithName:AsyaDriveServiceName
                 itemIdentifier:NSFileProviderRootContainerItemIdentifier
              completionHandler:^(NSFileProviderService *service, NSError *error) {
        if (service == nil) {
            NSLog(@"asya-drived: no link to the extension: %@ %ld", error.domain, (long)error.code);
            [self end];
            return;
        }
        [service getFileProviderConnectionWithCompletionHandler:^(NSXPCConnection *connection, NSError *problem) {
            if (connection == nil) {
                NSLog(@"asya-drived: no connection to the extension: %@ %ld", problem.domain, (long)problem.code);
                [self end];
                return;
            }
            [connection setCodeSigningRequirement:requirement];
            connection.remoteObjectInterface = [NSXPCInterface interfaceWithProtocol:@protocol(AsyaDriveExtensionEnd)];
            connection.exportedInterface = [NSXPCInterface interfaceWithProtocol:@protocol(AsyaDriveDaemonEnd)];
            connection.exportedObject = self;
            connection.interruptionHandler = ^{ [self end]; };
            connection.invalidationHandler = ^{ [self end]; };
            BOOL isLate = NO;
            @synchronized(self) {
                isLate = self.isOver;
                self.connection = connection;
            }
            [connection resume];
            if (isLate) {
                [connection invalidate];
                return;
            }
            [[connection remoteObjectProxyWithErrorHandler:^(NSError *failed) {
                NSLog(@"asya-drived: the extension does not answer: %@ %ld", failed.domain, (long)failed.code);
                [self end];
            }] beginWithProtocol:version];
        }];
    }];
}

@end

/// A connection to the extension of a domain. `closed` comes once, also when none came about; `context` is not used
/// after it. What is returned is given to `asya_fp_close`.
void *asya_fp_connect(const char *identifier, long version, void *context, AsyaMessage message, AsyaEvent closed) {
    AsyaConnection *end = [AsyaConnection new];
    end.context = context;
    end.message = message;
    end.closed = closed;
    NSFileProviderManager *manager = managerFor(identifier);
    if (manager == nil) {
        [end end];
    } else {
        [end openWith:manager protocol:version];
    }
    return (void *)CFBridgingRetain(end);
}

/// Sends a message, with a file or -1. The file stays the caller's.
void asya_fp_send(void *connection, const uint8_t *bytes, size_t length, int file) {
    AsyaConnection *end = (__bridge AsyaConnection *)connection;
    NSXPCConnection *to = nil;
    @synchronized(end) {
        to = end.isOver ? nil : end.connection;
    }
    int number = file < 0 ? -1 : fcntl(file, F_DUPFD_CLOEXEC, 3);
    NSFileHandle *handle = number < 0 ? nil : [[NSFileHandle alloc] initWithFileDescriptor:number closeOnDealloc:YES];
    [to.remoteObjectProxy take:[NSData dataWithBytes:bytes length:length] file:handle];
}

/// Ends a connection and lets it go.
void asya_fp_close(void *connection) {
    AsyaConnection *end = CFBridgingRelease(connection);
    [end end];
}
