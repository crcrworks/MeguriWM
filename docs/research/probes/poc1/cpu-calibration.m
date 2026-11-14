#include <mach/mach_time.h>
#include <libproc.h>
#include <sys/resource.h>
#include <unistd.h>
#include <stdio.h>
static double counter(void){struct rusage_info_v4 r={0};proc_pid_rusage(getpid(),RUSAGE_INFO_V4,(rusage_info_t*)&r);return (double)r.ri_user_time+r.ri_system_time;}
static double posix(void){struct rusage r;getrusage(RUSAGE_SELF,&r);return r.ru_utime.tv_sec+r.ru_utime.tv_usec/1e6+r.ru_stime.tv_sec+r.ru_stime.tv_usec/1e6;}
int main(void){mach_timebase_info_data_t tb;mach_timebase_info(&tb);double a=counter(),p=posix();uint64_t start=mach_absolute_time();while((mach_absolute_time()-start)*(double)tb.numer/tb.denom<250e6){}double b=counter(),q=posix();printf("{\"timebase_numer\":%u,\"timebase_denom\":%u,\"cpu_raw_ticks\":%.0f,\"cpu_converted_s\":%.9f,\"getrusage_s\":%.9f}\n",tb.numer,tb.denom,b-a,(b-a)*tb.numer/tb.denom/1e9,q-p);}
