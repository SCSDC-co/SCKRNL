ENTRY(_start)

SECTIONS {
    . = 0x40400000;
    __image_start = .;

    __text_start = .;
    .text : {
        KEEP(*(.text.boot))
        *(.idmap.text)
        KEEP(*(.text.vectors))
        *(.text .text.*)
    }
    . = ALIGN(4096);
    __text_end = .;

    __rodata_start = .;
    .rodata : { *(.rodata .rodata.*) }
    . = ALIGN(4096);
    __rodata_end = .;

    __data_start = .;
    .data : {
        *(.idmap.data)
        *(.data .data.*)
    }

    .bss : ALIGN(4096) {
        __bss_start = .;
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(16);
        __bss_end = .;
    }

    .stack (NOLOAD) : ALIGN(4096) {
        __stack_bottom = .;
        . += 0x10000;
        __stack_top = .;
    }

    __image_end = .;
    __image_size = ABSOLUTE(__image_end - __image_start);

    /* DWARF: kept for gdb/lldb, placed at address 0 so it never overlaps the image */
    .debug_aranges    0 : { *(.debug_aranges) }
    .debug_pubnames   0 : { *(.debug_pubnames) }
    .debug_pubtypes   0 : { *(.debug_pubtypes) }
    .debug_info       0 : { *(.debug_info) }
    .debug_abbrev     0 : { *(.debug_abbrev) }
    .debug_line       0 : { *(.debug_line) }
    .debug_frame      0 : { *(.debug_frame) }
    .debug_str        0 : { *(.debug_str) }
    .debug_loc        0 : { *(.debug_loc) }
    .debug_ranges     0 : { *(.debug_ranges) }
    .debug_macinfo    0 : { *(.debug_macinfo) }
    .debug_types      0 : { *(.debug_types) }
    .debug_line_str   0 : { *(.debug_line_str) }
    .debug_str_offsets 0 : { *(.debug_str_offsets) }
    .debug_addr       0 : { *(.debug_addr) }
    .debug_loclists   0 : { *(.debug_loclists) }
    .debug_rnglists   0 : { *(.debug_rnglists) }
    .debug_macro      0 : { *(.debug_macro) }
    .debug_names      0 : { *(.debug_names) }

    /* Linker-generated, not loaded; address 0 like the debug sections */
    .symtab   0 : { *(.symtab) }
    .strtab   0 : { *(.strtab) }
    .shstrtab 0 : { *(.shstrtab) }

    /DISCARD/ : { *(.comment) *(.eh_frame*) }
}
