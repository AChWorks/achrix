#define _GNU_SOURCE
#include <errno.h>
#include <unistd.h>
#include <sys/syscall.h>
#include <string.h>
int linkat(int x,const char *a,int y,const char *b,int z){
 if(strstr(a,"objects-v3/") && strstr(a,".record")){
 write(2,"INJECT EMLINK\n",14);errno=EMLINK;return -1;}
 return syscall(SYS_linkat,x,a,y,b,z);
}
