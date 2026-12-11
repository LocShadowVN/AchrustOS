KDIR ?= /lib/modules/$(shell uname -r)/build
LLVM ?= 1
PWD  := $(shell pwd)

.PHONY: all clean install dkms-install

all:
	$(MAKE) -C $(KDIR) M=$(PWD) LLVM=$(LLVM) modules

clean:
	$(MAKE) -C $(KDIR) M=$(PWD) LLVM=$(LLVM) clean

install:
	$(MAKE) -C $(KDIR) M=$(PWD) LLVM=$(LLVM) modules_install
	depmod -a

dkms-install:
	install -d /usr/src/achrust_guard-0.1.0
	install -m644 achrust_guard.rs Kbuild Makefile dkms.conf /usr/src/achrust_guard-0.1.0/
	dkms add -m achrust_guard -v 0.1.0 || true
	dkms build -m achrust_guard -v 0.1.0
	dkms install -m achrust_guard -v 0.1.0
