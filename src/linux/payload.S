.section .kernel, "a", %progbits
#ifdef K0_ZIMAGE
.incbin K0_ZIMAGE
#endif
