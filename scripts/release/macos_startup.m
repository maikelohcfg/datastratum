// Qualify a mounted application through its real Launch Services entry point.
#define main sharedSqlWorkbenchMain
#include "../macos-sql-ui.m"
#undef main
#include <dlfcn.h>
#include <sys/sysctl.h>

static NSDictionary *memorySnapshot(pid_t root) {
    typedef pid_t (*Responsible)(pid_t);
    Responsible responsible = (Responsible)dlsym(RTLD_DEFAULT,"responsibility_get_pid_responsible_for_pid");
    int room = proc_listpids(PROC_ALL_PIDS,0,NULL,0) + 4096;
    require(room > 4096, @"The process inventory is unavailable");
    NSMutableData *storage = [NSMutableData dataWithLength:(NSUInteger)room];
    pid_t *pids = storage.mutableBytes;
    int count = proc_listpids(PROC_ALL_PIDS,0,pids,room)/(int)sizeof(pid_t);
    NSMutableSet<NSNumber *> *members = [NSMutableSet setWithObject:@(root)];
    BOOL group = getpgid(root) == root;
    for(int i=0;i<count;i++) if(pids[i]>1 &&
        ((responsible && responsible(pids[i])==root) || (group && getpgid(pids[i])==root)))
        [members addObject:@(pids[i])];
    NSUInteger prior;
    do {
        prior=members.count;
        for(NSNumber *number in members.allObjects){
            pid_t children[128];
            int bytes=proc_listpids(PROC_PPID_ONLY,number.unsignedIntValue,children,sizeof(children));
            for(int i=0;i<bytes/(int)sizeof(pid_t);i++) if(children[i]>1)[members addObject:@(children[i])];
        }
    } while(members.count>prior);
    uint64_t rss=0, native=0, footprint=0;
    NSMutableArray<NSString *> *helpers=[NSMutableArray array];
    NSUInteger measured=0, footprintCount=0;
    for (NSNumber *number in members) {
        pid_t pid=number.intValue;
        struct proc_taskinfo info;
        if(proc_pidinfo(pid,PROC_PIDTASKINFO,0,&info,sizeof(info))!=sizeof(info)) continue;
        measured++;rss+=info.pti_resident_size;
        struct rusage_info_v2 usage;
        if(proc_pid_rusage(pid,RUSAGE_INFO_V2,(rusage_info_t *)&usage)==0){
            footprint+=usage.ri_phys_footprint; footprintCount++;
        }
        if(pid==root) {native=info.pti_resident_size;continue;}
        char path[PROC_PIDPATHINFO_MAXSIZE];
        if(proc_pidpath(pid,path,sizeof(path))>0){
            NSString *name=@(path).lastPathComponent;
            if([name containsString:@"WebKit"]) [helpers addObject:name];
        }
    }
    require(native > 0, @"Couldn't measure the launched process");
    return @{@"appRssBytes":@(native), @"attributedRssBytes":@(rss), @"measuredProcesses":@(measured),
             @"footprintProcesses":@(footprintCount), @"attributedFootprintBytes":@(footprint),
             @"attributedWebKit":helpers, @"responsibilityAvailable":@(responsible!=NULL)};
}
int main(int argc,const char *argv[]){
    @autoreleasepool {
        if(argc!=3 || !AXIsProcessTrusted())return 2;
        NSMutableDictionary *metrics=[NSMutableDictionary dictionary];
        @try {
            for(NSString *phase in @[@"firstLaunch",@"relaunch"]){
                NSTimeInterval started=NSProcessInfo.processInfo.systemUptime;
                launch(@(argv[1]),YES,NO,NO,NO,nil);
                waitName(@"Disconnected",nil,NO);
                NSTimeInterval ready=NSProcessInfo.processInfo.systemUptime;
                nap(4.0);
                NSMutableArray *samples=[NSMutableArray array];
                for(int i=0;i<6;i++){[samples addObject:memorySnapshot(product.processIdentifier)];nap(.25);}
                metrics[phase]=@{@"readyMs":@(llround((ready-started)*1000)),@"idleSamples":samples};
                closeProduct();app=NULL;nap(1.0);
            }
            NSData *bytes=[NSJSONSerialization dataWithJSONObject:metrics options:NSJSONWritingPrettyPrinted error:nil];
            require([bytes writeToFile:@(argv[2]) atomically:YES],@"Unable to store output");
        } @catch(NSException *e) {
            fprintf(stderr,"macOS startup check: %s\n",e.reason.UTF8String);
            closeProduct();return 1;
        }
    }
    return 0;
}
