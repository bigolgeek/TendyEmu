"""Download NES test ROMs used by integration tests.

The ROMs have unclear licences, so they are never committed. CI runs this file; the
`tendy-nes` integration suite names it as the source of the public ROMs it expects there.
"""

import hashlib
import io
import os
import shutil
import subprocess
import sys
import tempfile
import urllib.request
import zipfile

COMMIT = "95d8f621ae55cee0d09b91519a8989ae0e64753b"
BASE = "https://raw.githubusercontent.com/christopherpow/nes-test-roms/" + COMMIT + "/"

FILES = [
    ("other/nestest.nes", "f67d55fd6b3cf0bad1cc85f1df0d739c65b53e79cecb7fea8f77ec0eadab0004"),
    ("other/nestest.log", "442c4dd5539c7e88b3fd73c7b732a7eadbd22b47c2cd9e58397ef147f64f6f8f"),
    ("instr_test-v5/official_only.nes", "589b8835deb5cbc69618dac193a3dbd675540f7f2794e2d2a92e97beb8abc3cb"),
    ("instr_test-v5/all_instrs.nes", "353870c157242e3d428ef7387109deaee0d2e158bdb432ab9aae4e657072c785"),
    ("instr_timing/instr_timing.nes", "3d1bca14266f1e25b75a34ddd29c9df1ce9c6d990c8663a218f72e7861660fb0"),
    ("blargg_ppu_tests_2005.09.15b/palette_ram.nes", "11c1de16c67795b247169819a34b9d4dd46165478d6de19d7cd6e7311e906a80"),
    ("blargg_ppu_tests_2005.09.15b/sprite_ram.nes", "81275795ea64dfe22f05e35ef3316e6cf84eba40fc9538fc637a08bf263a3110"),
    ("blargg_ppu_tests_2005.09.15b/vram_access.nes", "a0cde2a3c98d9f62afcba62d4e8f4f4228574ff96ce96fbfdc777e1393c16ee6"),
    ("sprite_hit_tests_2005.10.05/01.basics.nes", "51819e8e502bd88fe3b7244198a074dbeef2e848f66c587be04b04f1f0d4bb52"),
    ("sprite_hit_tests_2005.10.05/02.alignment.nes", "125bbb3ce1e67370f1f4559c2ad3221e52a3e98880b9789400292b5f3a8b39e6"),
    ("sprite_hit_tests_2005.10.05/03.corners.nes", "9dd57776bc6267fe6183c5521d67cbe3fccc6662ae545eb2c419949bf39644d3"),
    ("sprite_hit_tests_2005.10.05/04.flip.nes", "5f7142bddb51b7577f93fa22f9f668efebbeea00346d7255089e1863acb9d46a"),
    ("apu_test/rom_singles/1-len_ctr.nes", "aacf86c1d773badd11392e54506a43a06a3dd0b67a4c255909d1daf770a4a1e2"),
    ("apu_test/rom_singles/2-len_table.nes", "c002ff1483b4dfb36a6eb004d49739cd58a2dff16e0bac167d5a7c12235caeeb"),
    ("apu_test/rom_singles/3-irq_flag.nes", "dd888551665937391a2d691b1f96d1858316dbfce4951306146e9e396367f079"),
    ("apu_test/rom_singles/7-dmc_basics.nes", "547324867ee0ba2aa11401001d8d1288530aa4e0ecaaac1667ce79980a388ec1"),
    ("apu_test/rom_singles/8-dmc_rates.nes", "5d9a79a505b37fa277cacc95a362f7e2a56e59ace7a698213d78432cc06a8867"),
    ("MMC1_A12/mmc1_a12.nes", "42f622a8f3c5d352cdffdad7e2fdbc982c9ef97cf83e98ac71230df86cc85fc1"),
    ("instr_test-v5/rom_singles/01-basics.nes", "4dd1cdd406bc3f747972e7da314ce8ca89321eb7a836c1ced569ee54ae44a384"),
    ("instr_test-v5/rom_singles/02-implied.nes", "1c4d4fa130cf6feebc072543a5cd3627ae71063b56b08642bf43e9a6c6f44996"),
    ("instr_test-v5/rom_singles/03-immediate.nes", "6f7ad8ff31c762c37deaee0f323df03eb94025cf1f3b0343ebe6fe567da0e943"),
    ("instr_test-v5/rom_singles/04-zero_page.nes", "7a8feada4bb4460250c8f05401e5d728878bbe71956756d0b11d488e57eb12fd"),
    ("instr_test-v5/rom_singles/05-zp_xy.nes", "767f422dc4e651e331456b207f7c6d60d19329fde0c0827e83591dbd91ae5e23"),
    ("instr_test-v5/rom_singles/06-absolute.nes", "98df36dc4fcc4f37d9eb0539c71283020776b1e5dc6a6ce58671739a8d6534af"),
    ("instr_test-v5/rom_singles/07-abs_xy.nes", "9ff58d77d8d384cc918fcd3ed877898c5e7330cd475ed2dafb11cbe80ff32eff"),
    ("instr_test-v5/rom_singles/08-ind_x.nes", "2ec6f5d4a8caee5d8295cebe563f203c26ea9bc05f1dbc967feb88f5dc4f261f"),
    ("instr_test-v5/rom_singles/09-ind_y.nes", "0fbc8b228d5daa83a4a083bf87ae3a61b5247ebdd91a6b91c8cf8c42784804ac"),
    ("instr_test-v5/rom_singles/10-branches.nes", "63ab768e88931db6f7dfcfafe43d5e29ebc3dcb80da8fc7fcda8c930f34aef54"),
    ("instr_test-v5/rom_singles/11-stack.nes", "c534191fe3ea4c8940944fda98dd58eb42710268d453f97e8e2c4ae7f15f9cdb"),
    ("instr_test-v5/rom_singles/12-jmp_jsr.nes", "f5b4652690fc04e6b573a2b3b54a29407ad0615d3c264e7cb618b6694b50de55"),
    ("instr_test-v5/rom_singles/13-rts.nes", "b711d25bc55585c252046a1304a0bc64c13cacce7c96a1bac5c8e91f9fc2597f"),
    ("instr_test-v5/rom_singles/14-rti.nes", "f084b00605be1840946b53935032581e68abe1bb24479942751cfe46ddfcb280"),
    ("instr_test-v5/rom_singles/15-brk.nes", "da7ae9a191c4483b540771e15b1f6f18df68f1d1ecd717b59ea8b1ee3596ec3e"),
    ("instr_test-v5/rom_singles/16-special.nes", "7d03410b61784e49920901e84b00a4f31a19078391f20005c6fac9036d2190f7"),
    ("instr_timing/rom_singles/1-instr_timing.nes", "e260068839fe3d0402376e97e4ee15f5790ee77c701fd0700bba057527910222"),
    ("instr_timing/rom_singles/2-branch_timing.nes", "0afaa393f375844ab98834c1ecba7fa6d8c44880c8b6e738936d0f04a84c8538"),
    ("sprite_hit_tests_2005.10.05/05.left_clip.nes", "69b329658c17b953f149c2f0de77eb272089df22c815bd2fd3d6f43206791c13"),
    ("sprite_hit_tests_2005.10.05/06.right_edge.nes", "8e6653fcb869e06873e29e5e4423122ea72ba0bf38f3ba9e39f471420db759a4"),
    ("sprite_hit_tests_2005.10.05/07.screen_bottom.nes", "05849956f80267838c5b6556310266b794078a4300841cbb36339fd141905a0b"),
    ("sprite_hit_tests_2005.10.05/08.double_height.nes", "127fd966b6b32d6d88a53c5f59d7e938827783c9ad056091f119be1c4ab21c71"),
    ("sprite_hit_tests_2005.10.05/09.timing_basics.nes", "311698c717e50150edd0b5fd0016c41de686463205c20efb5630d6adb90859fd"),
    ("sprite_hit_tests_2005.10.05/10.timing_order.nes", "0f36bc07bfe51c416e3cc1a5231053572aa6b15aa60e6d2fd0568be49b6dc2e9"),
    ("sprite_hit_tests_2005.10.05/11.edge_timing.nes", "5a7c121f6e76617be88a0a7035c0e402293be5c685c95b97190a8d70835736ab"),
    # Entries that are full URLs are downloaded as-is instead of from nes-test-roms.
    ("cpu_interrupts_v2/rom_singles/1-cli_latency.nes", "e402d36118f77dcbbe8ddca90c15fc76a46bcb30b25cb028c383e4a621de5fc0"),
    # ppu_vbl_nmi #04 is nmi_control: the mirror has no 04-vbl_off_timing.nes (checked against the
    # tree at COMMIT), so "all ten" is 01-03 + 04-nmi_control + 05-10.
    ("ppu_vbl_nmi/rom_singles/04-nmi_control.nes", "84722c75b896c47c8642f83220230fe14f0a31e55e26ecb83c400e6a26d91b32"),
    ("ppu_vbl_nmi/rom_singles/01-vbl_basics.nes", "06aea5af4edab4e3141c939cd5ac9936f8758203b25dcaf84ae1a09db49e024a"),
    ("ppu_vbl_nmi/rom_singles/02-vbl_set_time.nes", "dd98856130078844e3aa4bd95a9be8ab501ea84c089f1d8ad49a1b20af4b3a80"),
    ("ppu_vbl_nmi/rom_singles/03-vbl_clear_time.nes", "787fdaa4dd6c5b6df5f4308fb6d55b57e2c2f69bd5ecdf8ad5c69735db4fcc72"),
    ("ppu_vbl_nmi/rom_singles/05-nmi_timing.nes", "72e515d689d7404ae5779b8c9c4c7b3563a755a94bd44864516f1b03df044482"),
    ("ppu_vbl_nmi/rom_singles/06-suppression.nes", "811dd5997bbf48c2e5687ab06845f17ea76b2be472786596c334137582cc72aa"),
    ("ppu_vbl_nmi/rom_singles/07-nmi_on_timing.nes", "1ed154363660b5775b112ae63ce9bb4e400ebde2afef4d0ac12fc433efda3702"),
    ("ppu_vbl_nmi/rom_singles/08-nmi_off_timing.nes", "1d2a4093091c8e58a7f99d6a3531bbc6346b52cfc59bcb17ca04c1f2376cf2fc"),
    ("ppu_vbl_nmi/rom_singles/09-even_odd_frames.nes", "1ac04283021ddd9294cc74ee709c55e20a350dc4815c15a8a93b3654837e858d"),
    ("ppu_vbl_nmi/rom_singles/10-even_odd_timing.nes", "7217d2d172ce11ad45c4da40c2f22201cf0eb758bc2cd8dd39d2cf0a7d4ca83e"),
    ("apu_test/rom_singles/4-jitter.nes", "bff573d72d0f134fe307f0bb8b968b8d2ffdb85e8aadad9c152839068d6db32a"),
    ("apu_test/rom_singles/5-len_timing.nes", "4d88f8cc0b21303dc151af4d0f4169d79284634a73082d7ea1ae5cfafedd1e46"),
    ("apu_test/rom_singles/6-irq_flag_timing.nes", "fc1daff82dd1a49c7c1242392ffbf1c6f44fb70156868582117f2a844cc4dffd"),
    ("apu_test/apu_test.nes", "00d4722bae1c82a14528dd3220462d3fb9ce4b14b8cec996619dea23e07fef0a"),
    ("branch_timing_tests/1.Branch_Basics.nes", "7b69e3044eaeb86317147a900d1f4a467b666f59d375ec1ba6658233f23786cd"),
    ("branch_timing_tests/2.Backward_Branch.nes", "f7966e9b86b04b4adb987439a442e926e9cfe6bb71436dd5dd56f41f9eb029a4"),
    ("branch_timing_tests/3.Forward_Branch.nes", "d0fbc6b1899bc948172c45f37a981eb0dade212d7e807cc56efedae93d6f9c9b"),
    ("cpu_dummy_reads/cpu_dummy_reads.nes", "db4f91b80c5fbc123e7dcb420fb7fea9b8a18613edf4de7f3d1e3ed95e3117c9"),
    ("cpu_dummy_writes/cpu_dummy_writes_oam.nes", "7c1d71a38b2e873d0874add8b823ff39b99151bb29f50096d8021787020c566c"),
    ("cpu_dummy_writes/cpu_dummy_writes_ppumem.nes", "f59ac329f4872277ccbeff9dd595b901d861af8d53e8a43dcca93bb86752a6b3"),
    ("cpu_exec_space/test_cpu_exec_space_apu.nes", "9036b3d64b7f4e0ac7d44ed85eafb4b2f93ffd2ca2ddecc19f1e0d2bec3574fe"),
    ("cpu_exec_space/test_cpu_exec_space_ppuio.nes", "9f7f24d420033e032f5da0e1eb721cce1d843e032b31973acddb0255ef479251"),
    ("cpu_interrupts_v2/cpu_interrupts.nes", "ccbac4e824eb96ecfe8b82d331a083be186eb6776aa57e25c52251eaf7df9c4f"),
    ("cpu_interrupts_v2/rom_singles/2-nmi_and_brk.nes", "6e6bf6205930afcfebdc213c583df53986a688a8b36f8856b805ef4c1853e6eb"),
    ("cpu_interrupts_v2/rom_singles/3-nmi_and_irq.nes", "3008a9524d174a8aca562ff0361eba81da53e38cf1ebb5125322fe151f14d945"),
    ("cpu_interrupts_v2/rom_singles/4-irq_and_dma.nes", "6d7b4c1947ada64679af56cf0c227286b2408afe1747dfaa4dc7363d57ff87f6"),
    ("cpu_interrupts_v2/rom_singles/5-branch_delays_irq.nes", "f9e10b4a24d8f3cd3e51fb7457c72858aab96a6467fdbbd806d0661c2d32fdc7"),
    ("cpu_reset/ram_after_reset.nes", "f1802a5618aaaa0c4d592caa45b0b13c54082af93fc311bda0c27bceacbc7c7f"),
    ("cpu_reset/registers.nes", "a30f33fb6c9f56012fba38dc85ddc3dccc06bfc0b25fef7711b63f8207279715"),
    ("dmc_dma_during_read4/dma_2007_read.nes", "a2e0fa3f6f155cbe0b8c9517b2f6a57f1fd68f13711c11d6d2fe5676c522d7b2"),
    ("dmc_dma_during_read4/dma_2007_write.nes", "54c75d491c685fb4cfff281bcf3e199a41e95f6c523e2b0607d67ba039f19f84"),
    ("dmc_dma_during_read4/dma_4016_read.nes", "c6af72e11c197b449129921a9992db2351d9121bb593b3d0ab71895b646b0ebe"),
    ("dmc_dma_during_read4/double_2007_read.nes", "779e6e7db863a7405a3dda8723b8517a23d271e78ce4802970fb0a7d3039ce6b"),
    ("dmc_dma_during_read4/read_write_2007.nes", "bc5281ca3f12a6d0ac9fe1a5e727ecc3cac5fc6a47f45ac130d644f0dbd522cf"),
    ("instr_misc/instr_misc.nes", "b6762e20a285216304dfd2b5e1f192459354b23a5e48b2f5f9fb7cb0dac51243"),
    ("instr_misc/rom_singles/01-abs_x_wrap.nes", "892e892b3b5d3526913b5491252f628d987baf44509dd28a7d109efc8a16bacc"),
    ("instr_misc/rom_singles/02-branch_wrap.nes", "2e535f572a16ab0e27bf6e076de6aaa2a9885c9ae1b02acda7853810529b24c5"),
    ("instr_misc/rom_singles/03-dummy_reads.nes", "9210b8a274c060e0abf9cf7a9f4a140598a8fa01ce852b0a9aef500c9728e822"),
    ("instr_misc/rom_singles/04-dummy_reads_apu.nes", "3e4e974a57b82247861576bc855b589fa6d00291ec159f79795c9e3f50c39fef"),
    ("oam_read/oam_read.nes", "f298973dabeb61ca35007445f7a615f77e87703c958c870986af83b1aabde926"),
    ("oam_stress/oam_stress.nes", "95882d72a7acabe928fd277e3b3e0372f21ef3d41e36d7d8fb17fc017a356f70"),
    ("ppu_open_bus/ppu_open_bus.nes", "d4208a3ff6340532dd0fced7f9d408d5b6585853a0ddc9c1f64ee1722ef08e67"),
    ("ppu_read_buffer/test_ppu_read_buffer.nes", "230a52fc557c098eba163801d1b6bbf9f57fe8c5ff79a3f968c804dedb1290ba"),
    ("sprdma_and_dmc_dma/sprdma_and_dmc_dma.nes", "db3199bc1b0bdc07a316b3ab999d8fd8bb361456d2154e364c132cb06a26a10f"),
    ("sprdma_and_dmc_dma/sprdma_and_dmc_dma_512.nes", "3789f5134b0561b4344e3f4ce08b4d2a416f67435e083917a80d87fdb9d3583c"),
    # bisqwit sprite_overflow_tests: five ROMs (1.Basics .. 5.Emulator). The mirror has no
    # 1.9-sprites_ntsc / 2.Sprite_RAM_overflow names; 1-4 are TASVideos rows, all five are also
    # asserted in tests/tasvideos.rs.
    ("sprite_overflow_tests/1.Basics.nes", "1a6782f63ccb3a3dd1aa6a24272036c9c3aa232c2d1ff0b21e872741a3ee4fe2"),
    ("sprite_overflow_tests/2.Details.nes", "6405a7ff1042fe7a50d9bfe521e43460a3251799425bd3e1863b29b67e7cd587"),
    ("sprite_overflow_tests/3.Timing.nes", "2252ec8fc35932b408f409ef9b6863edf084aa871fc10ad180b0ac4c2468ef8c"),
    ("sprite_overflow_tests/4.Obscure.nes", "aebf2199344321465ae0d8dcd81f6c528c7f661f31f1814711365b4e573a8263"),
    ("sprite_overflow_tests/5.Emulator.nes", "cf994454219696de82794f0b84f2bd63458444d12a1171c85bba8697ab94acb4"),
    ("vbl_nmi_timing/1.frame_basics.nes", "719bf4b4ea9022aad4216b159f59846ea57f98c8bddc5069b70286f5b810e998"),
    ("vbl_nmi_timing/2.vbl_timing.nes", "39231f002784b62e5d0ab67735855198b6b62c6c6ef06b0549333cd818879fb2"),
    ("vbl_nmi_timing/3.even_odd_frames.nes", "268d5e305ab73a29ff524906f92db7da1944763ea3de464e14a44c5b4199049e"),
    ("vbl_nmi_timing/4.vbl_clear_timing.nes", "8552a65de49b677cdf7fd419f5ac51f96766786e1e1442f6f9d62c87f4c15c2c"),
    ("vbl_nmi_timing/5.nmi_suppression.nes", "059c8df6a9b41a95e827608f1c0edb496b763e0c2b861f22614f5f228f1e10aa"),
    ("vbl_nmi_timing/6.nmi_disable.nes", "4573dcff3c57351b0e6ce76d86334586ba3d1cd6d4f9ec014887e94912f543cf"),
    ("vbl_nmi_timing/7.nmi_timing.nes", "26a2475828ef9ebd6178129f530a8aaa6f9f1ddd493616f1524d8323d6e56a4c"),
    ("mmc3_test_2/rom_singles/1-clocking.nes", "b06d8a97f0ca672be92c841d6af7d1e650696e86e9cc0cf6eeb90d67a6ab499b"),
    ("mmc3_test_2/rom_singles/2-details.nes", "e7af16c764b119e60effb7b1cfeec3dd8e2e657041283693cdbbeedb4081f1e3"),
    ("mmc3_test_2/rom_singles/3-A12_clocking.nes", "b375f15b9f9d372c8084b9c50928be9e41a3ac48be831ce82d203c18891433ad"),
    ("mmc3_test_2/rom_singles/4-scanline_timing.nes", "14a220b9d1272acc7a820ab38e9762a7cdf2d54c65e753be87f23dfcaf1bb845"),
    ("mmc3_test_2/rom_singles/5-MMC3.nes", "e0824123d60b83868dac1189b28250f8e10376a01be468a5a74aa59937cb32ca"),
    ("mmc3_test_2/rom_singles/6-MMC3_alt.nes", "56698b6918453d161a8d4e51f66e363d6966b054939c8176c53c401a6b55269b"),
    # Optional third field: file name to save as (basenames collide across suites).
    ("mmc3_test/1-clocking.nes", "57c77c66edde8c45e17bda02691dd3c7fd0b270c1ec024dff4e11a7778dfaa37", "mmc3_old_1-clocking.nes"),
    ("mmc3_test/2-details.nes", "89e1f16514aafeee90b5ab849dd73dbf1456dbd363ec2e3b798461125a33068a", "mmc3_old_2-details.nes"),
    ("mmc3_test/3-A12_clocking.nes", "dc6779b3d64e27b8d3b2b6dee7a1b528b9b6401ac0e6a9a1d5ab928dcd8ad6bb", "mmc3_old_3-A12_clocking.nes"),
    ("mmc3_test/4-scanline_timing.nes", "0474550dbf811bf1acda2178bf355edd5c100088479a09d881f84994c1690b82", "mmc3_old_4-scanline_timing.nes"),
    ("mmc3_test/5-MMC3.nes", "f714089b5d056a50d63854a8d13359914d20d6144d8b25e48f880116ae73d8fd", "mmc3_old_5-MMC3.nes"),
    ("mmc3_test/6-MMC6.nes", "e6bdbadf46cc4bf7b26e496ecab44e60a8b1279c1b9cf16df090c9832adf6943", "mmc3_old_6-MMC6.nes"),
    ("mmc3_irq_tests/1.Clocking.nes", "699d0644bd2b6ff4c9ba598c9609f4a3da536594b6363585b2caf82cf337ac88", "mmc3_irq_1.Clocking.nes"),
    ("mmc3_irq_tests/2.Details.nes", "0af95238b69806c072c28aed0fa8ad812157dfee928a6c9cea8d5420268baade", "mmc3_irq_2.Details.nes"),
    ("mmc3_irq_tests/3.A12_clocking.nes", "3b936e1079f12bdc5e55aa82def017ddc76fd79e3879ff0478d41ca718302e7c", "mmc3_irq_3.A12_clocking.nes"),
    ("mmc3_irq_tests/4.Scanline_timing.nes", "3369e8f73a96ec97918c6c9440804a369a19256c57df91e62881555f21528894", "mmc3_irq_4.Scanline_timing.nes"),
    ("mmc3_irq_tests/5.MMC3_rev_A.nes", "6b662c2d08ee4094d89b6d1ddde330e47f81929fb642dc217b6e4c33f8926944", "mmc3_irq_5.MMC3_rev_A.nes"),
    ("mmc3_irq_tests/6.MMC3_rev_B.nes", "d8a2af42cdafe8046b36109e6f6ff71ca0d7f5d62c7d5953e0aa1d1828a86088", "mmc3_irq_6.MMC3_rev_B.nes"),
    # TASVideos accuracy-test list (#124): saved as tas_<suite>_<name>.nes.
    ("apu_mixer/dmc.nes", "036e7a3222f56e7a823b693bae0243e6c8c7ae032defbbd15c8631da468d6ea7", "tas_apu_mixer_dmc.nes"),
    ("apu_mixer/noise.nes", "47b637cc911dc4416f55891c67976780e0985b6729b339a3f1db277ef6bd4910", "tas_apu_mixer_noise.nes"),
    ("apu_mixer/square.nes", "b16e333a2d3698201fc45c21375507a80981928562d3b10f865e23da3922696a", "tas_apu_mixer_square.nes"),
    ("apu_mixer/triangle.nes", "3756d4be75126ab51b40e013e60a125e0f6f198307dcfb9612cd4477f6762279", "tas_apu_mixer_triangle.nes"),
    ("apu_reset/4015_cleared.nes", "ef83bc2831f0ddb9e563ac5cbcfa21b129f092911ef42adabae7d47b3e990d95", "tas_apu_reset_4015_cleared.nes"),
    ("apu_reset/4017_timing.nes", "0e6072c6dcee98fb73dc7f3af2e48face78be300e8510515ed48dc75d15c1f13", "tas_apu_reset_4017_timing.nes"),
    ("apu_reset/4017_written.nes", "022bd3b45a733179d9a0a9bf0311d09ca81419d7e7434e6f559e42650b39616b", "tas_apu_reset_4017_written.nes"),
    ("apu_reset/irq_flag_cleared.nes", "e2435b213bf21065b7c9c645359500c1c860a7395d12d051232ab14dad1b0bb5", "tas_apu_reset_irq_flag_cleared.nes"),
    ("apu_reset/len_ctrs_enabled.nes", "e05546cbfaa1414d9193b0212084b324ea6b13130af5f171a34c9e574f5ac373", "tas_apu_reset_len_ctrs_enabled.nes"),
    ("apu_reset/works_immediately.nes", "c750113762ee375319b1bfbf65c457875dbb194649d7e7b3594fba38eb8eefa1", "tas_apu_reset_works_immediately.nes"),
    ("blargg_apu_2005.07.30/01.len_ctr.nes", "e1e3a29ab5369ab84a6f5f2f426c64bde86b9a1d26a906739d43fbf624bb8829", "tas_blargg_apu_2005.07.30_01.len_ctr.nes"),
    ("blargg_apu_2005.07.30/02.len_table.nes", "63cc6a57fae3da5e30df9520d02b723c5b93789e8a6eef6793f876345b245b51", "tas_blargg_apu_2005.07.30_02.len_table.nes"),
    ("blargg_apu_2005.07.30/03.irq_flag.nes", "6f71c7e3de4b6c00da92c20a86c1c2095196a55dc201ee3286004ecf33a08c2f", "tas_blargg_apu_2005.07.30_03.irq_flag.nes"),
    ("blargg_apu_2005.07.30/04.clock_jitter.nes", "46fa69b26fe8c24dc1d0b5908f90ab0141972eeb607bd563d28f53d6f4543fe6", "tas_blargg_apu_2005.07.30_04.clock_jitter.nes"),
    ("blargg_apu_2005.07.30/05.len_timing_mode0.nes", "606802d6849ccfcf74e907a8512c03a50d443752d1f616e62a242a1fa7eca0ff", "tas_blargg_apu_2005.07.30_05.len_timing_mode0.nes"),
    ("blargg_apu_2005.07.30/06.len_timing_mode1.nes", "0f34e26d56ad235d8d6d63565ed4728fbd0b9b8590a4fd4048eaf64283b429d4", "tas_blargg_apu_2005.07.30_06.len_timing_mode1.nes"),
    ("blargg_apu_2005.07.30/07.irq_flag_timing.nes", "851c9698941d51da34b4bfbc9644aa08ee41b39c6c814cc9b8412c204ea68085", "tas_blargg_apu_2005.07.30_07.irq_flag_timing.nes"),
    ("blargg_apu_2005.07.30/08.irq_timing.nes", "0a20a2b9ca9a8e78d65b500b161294c889399f0ff048edd104b07b15255946ca", "tas_blargg_apu_2005.07.30_08.irq_timing.nes"),
    ("blargg_apu_2005.07.30/09.reset_timing.nes", "bb04f8328a51abb2d17e6e5362b8375f3cbfbf0641733d068b22f23e7dc588e6", "tas_blargg_apu_2005.07.30_09.reset_timing.nes"),
    ("blargg_apu_2005.07.30/10.len_halt_timing.nes", "cbdaa9a5cf9c19ba2360d3349a47922eec25a3e610374d963c422f2b67c57ac9", "tas_blargg_apu_2005.07.30_10.len_halt_timing.nes"),
    ("blargg_apu_2005.07.30/11.len_reload_timing.nes", "40e633285a4a8710780bfd80d346dee62406f4be161eb75615f469cd9e84e132", "tas_blargg_apu_2005.07.30_11.len_reload_timing.nes"),
    ("dmc_tests/buffer_retained.nes", "32aaccfa2fda811d1127feeaf4dcf36cf1803cca866800c71815dfb86254daae", "tas_dmc_tests_buffer_retained.nes"),
    ("dmc_tests/latency.nes", "346c182ce408280a4fb14513f18ae519b135136a250ed3738abc295a6a1b2208", "tas_dmc_tests_latency.nes"),
    ("dmc_tests/status_irq.nes", "81013c38721e966f037969aae7c66a5f904fc706f96437910b93f7262cb77a70", "tas_dmc_tests_status_irq.nes"),
    ("dmc_tests/status.nes", "ef18582e0625dfe522bdf2f8b0b16cd221c630940fbc97c52c8cf23832ce92bd", "tas_dmc_tests_status.nes"),
    ("dpcmletterbox/dpcmletterbox.nes", "dbf91829a13baa8ab672fb6846be7c5ca8f5e2826ef939c189e261ed9ba43729", "tas_dpcmletterbox_dpcmletterbox.nes"),
    ("volume_tests/volumes.nes", "36c4628d400212adb61bc08f2f7b32c522e4c2d3ae949d35304ea4b12fed0df8", "tas_volume_tests_volumes.nes"),
    ("blargg_nes_cpu_test5/cpu.nes", "782b97d45ade98f642893341277bf161d6ff0f973fd0de0de3753d844e931940", "tas_blargg_nes_cpu_test5_cpu.nes"),
    ("blargg_nes_cpu_test5/official.nes", "5b412b3940abe3f9ed562b86b93cf660688bee95eba927c4dacd53c9da89fe9a", "tas_blargg_nes_cpu_test5_official.nes"),
    ("cpu_timing_test6/cpu_timing_test.nes", "6ab4fe8af23b12ca0dfccfc030de3d4069bf2498e3ef20ddcf1ca75555065b85", "tas_cpu_timing_test6_cpu_timing_test.nes"),
    ("instr_test-v3/rom_singles/01-implied.nes", "3093a51eb7f5c7c6af138ab74486e79df2488e6a0814e67e415ae67e1975a367", "tas_instr_test-v3_01-implied.nes"),
    ("instr_test-v3/rom_singles/02-immediate.nes", "5ce057d05b17f7a1548cbb13c80a22a9e9ed46e715f228110fb3c169f98210c8", "tas_instr_test-v3_02-immediate.nes"),
    ("instr_test-v3/rom_singles/03-zero_page.nes", "cf6b1f841b593a58e80d607dee25d2826cb2a26e39ff4eb082f21cde7946f96e", "tas_instr_test-v3_03-zero_page.nes"),
    ("instr_test-v3/rom_singles/04-zp_xy.nes", "248fc480302c9d97aaff693e50fc6658eb3dfc38e17374b91a6b47fcd84d784a", "tas_instr_test-v3_04-zp_xy.nes"),
    ("instr_test-v3/rom_singles/05-absolute.nes", "eb396171be156bdb82caa1f447d883fac95f6e037d25b28c6c1970469caf981b", "tas_instr_test-v3_05-absolute.nes"),
    ("instr_test-v3/rom_singles/06-abs_xy.nes", "9267bde58135ac34b959b0b299f4ac7a65a66813edce2266d9d5532b162afa3f", "tas_instr_test-v3_06-abs_xy.nes"),
    ("instr_test-v3/rom_singles/07-ind_x.nes", "9640c36982ad8021a69725926adb410370ac630738d2cfce37f9c143d6ee4c19", "tas_instr_test-v3_07-ind_x.nes"),
    ("instr_test-v3/rom_singles/08-ind_y.nes", "2154f645e4d58defef3e7023b7456a8d367b381f192a32fcc6a1d7e36c39546e", "tas_instr_test-v3_08-ind_y.nes"),
    ("instr_test-v3/rom_singles/09-branches.nes", "1ac05f2864cb72824269e3352d2591ad9cadab8d294bbc883a5ba1c29bd6c1d0", "tas_instr_test-v3_09-branches.nes"),
    ("instr_test-v3/rom_singles/10-stack.nes", "16c523a892125d3e496c976c1b5ce239b01a630316c57d47999f11d6dd831883", "tas_instr_test-v3_10-stack.nes"),
    ("instr_test-v3/rom_singles/11-jmp_jsr.nes", "903e341e4e460f8e4633e6bd1d169a865d34008d533fa2561319d88f24d38171", "tas_instr_test-v3_11-jmp_jsr.nes"),
    ("instr_test-v3/rom_singles/12-rts.nes", "e6e08c5169adf685188ddef5f36a5b433c628ab2e818a329f9537e3de3fffb69", "tas_instr_test-v3_12-rts.nes"),
    ("instr_test-v3/rom_singles/13-rti.nes", "5a834bae00aede3ee9e066338207ca4cbf5d91131fe069f1bf498b8be757dd0e", "tas_instr_test-v3_13-rti.nes"),
    ("instr_test-v3/rom_singles/14-brk.nes", "f803978b90094bda7e7e7194ae7dcb814167733c0baa1e35a6985ee23f650c66", "tas_instr_test-v3_14-brk.nes"),
    ("instr_test-v3/rom_singles/15-special.nes", "7b2f490c2fadf0e2ff6e1582c857e6a75e7c90405fce2b7131d74f9ab73de45d", "tas_instr_test-v3_15-special.nes"),
    ("instr_test-v3/all_instrs.nes", "0c276c84b578ac43b7bce7f611c29a4d77e8d06b2336b362ae4024a67fefbe02", "tas_instr_test-v3_all_instrs.nes"),
    ("instr_test-v3/official_only.nes", "5f331a713ff60c496e9d0173332dd37365080c62158ffc71ba2d9f8bbdc62c99", "tas_instr_test-v3_official_only.nes"),
    ("nes_instr_test/rom_singles/01-implied.nes", "7b2c08954fc82a0cd1796b02ec79afed598d951356921a3a09b47906781ce5f2", "tas_nes_instr_test_01-implied.nes"),
    ("nes_instr_test/rom_singles/02-immediate.nes", "514f9114a1fe95c2baa086a84a962ae83947997517003da849e336838e841399", "tas_nes_instr_test_02-immediate.nes"),
    ("nes_instr_test/rom_singles/03-zero_page.nes", "1454d1b3b6ba0d3781b9136ba70173590388216790dcbe6f234f6b5507ebfbaf", "tas_nes_instr_test_03-zero_page.nes"),
    ("nes_instr_test/rom_singles/04-zp_xy.nes", "e36cba0e33f8b659b7e07911b1e411c5ca8070e7149560ae64e6614e3d5d004a", "tas_nes_instr_test_04-zp_xy.nes"),
    ("nes_instr_test/rom_singles/05-absolute.nes", "d72284f5e2a0b495f50a6207b424bd59b5a1d7bc651ac48a04c761e85442dfb0", "tas_nes_instr_test_05-absolute.nes"),
    ("nes_instr_test/rom_singles/06-abs_xy.nes", "f02d67978b30a693e9d6ebd8a31b9f5dbdf92c180366458e18197024a1e9c108", "tas_nes_instr_test_06-abs_xy.nes"),
    ("nes_instr_test/rom_singles/07-ind_x.nes", "1b1d89c04ccd7fa938315c6e98dc35d7b943514ed97f501ea6aa1b8091d99597", "tas_nes_instr_test_07-ind_x.nes"),
    ("nes_instr_test/rom_singles/08-ind_y.nes", "6e458dbb0f78dd5adcdef20a92a911e58804554478994432fc83e70616296a61", "tas_nes_instr_test_08-ind_y.nes"),
    ("nes_instr_test/rom_singles/09-branches.nes", "6d675caa8f29a9c695f616b82b6c7cb968fc7e2ca6282035e7255fe42085c8ff", "tas_nes_instr_test_09-branches.nes"),
    ("nes_instr_test/rom_singles/10-stack.nes", "799160a3c982702638b41f5a115bc4286a036ac3f233184dd302aefe1afea6b5", "tas_nes_instr_test_10-stack.nes"),
    ("nes_instr_test/rom_singles/11-special.nes", "1abc8c2164ff09fbaf11e3e302f5783ddef6dea037ba65694fdfd8c5fc8a9966", "tas_nes_instr_test_11-special.nes"),
    ("exram/mmc5exram.nes", "8297cfb986a8393ffbd47549b120d16fac53c1bf96da4f26ceb9ff30ecca50d2", "tas_exram_mmc5exram.nes"),
    ("blargg_ppu_tests_2005.09.15b/power_up_palette.nes", "4a02958db36d1e1affb6e6b80d556e4a6840847cc42027d2c875fbe917db9f49", "tas_blargg_ppu_tests_2005.09.15b_power_up_palette.nes"),
    ("blargg_ppu_tests_2005.09.15b/vbl_clear_time.nes", "1a1d3ae8062ce0d4f1f3eafa35bf3c3e5df94fe198e7630a09678a60b03b73a0", "tas_blargg_ppu_tests_2005.09.15b_vbl_clear_time.nes"),
    ("nmi_sync/demo_ntsc.nes", "6f630cf1b37fea5c34d62800855a5384e8bacd578aba3131752f1fb777b4638a", "tas_nmi_sync_demo_ntsc.nes"),
    ("scanline/scanline.nes", "cde711acf138fa8287c7173f2d4862ae17f898d76ca282b12511dbeec1c264ff", "tas_scanline_scanline.nes"),
    ("scrolltest/scroll.nes", "04ebe8b768ffc31fc1fa18a21f2e1884d0d3df2588f5efee53e881a339874db7", "tas_scrolltest_scroll.nes"),
    ("tvpassfail/tv.nes", "ef6f28af4f9f893f696be477540373d912cc1b873146ba90273d099988d8e0cc", "tas_tvpassfail_tv.nes"),
    ("PaddleTest3/PaddleTest.nes", "3b4ab0f028e6e977a2e8856aa273e2d3452b8bb761ab7aad5a3f95d30fef6a02", "tas_PaddleTest3_PaddleTest.nes"),
    ("read_joy3/test_buttons.nes", "15f53317fd2adf8454256fdafb4ea6c5fb27940166adcdadd17e9e6fb94fdfac", "tas_read_joy3_test_buttons.nes"),
    ("read_joy3/thorough_test.nes", "e59de3d542043acd1dbca1e499ea9987b581f8be168ba88603e6e90826f87cf9", "tas_read_joy3_thorough_test.nes"),
    ("full_palette/flowing_palette.nes", "bcac93cba22243da0625e82126c4c12bf529b20b57dcc626d8cb0776df5156f0", "tas_full_palette_flowing_palette.nes"),
    ("full_palette/full_palette_smooth.nes", "cf3dccb3e149d6edfd53d1d020bce988973c732f51e5cfbedac1c69fedec495f", "tas_full_palette_full_palette_smooth.nes"),
    # Not in the pinned nes-test-roms commit: blargg's own site is gone and TASVideos' Dropbox link
    # is dead, so this is the copy the Wayback Machine kept of the original download (sha256 pinned,
    # so a changed archive fails the fetch instead of silently changing the test).
    ("https://web.archive.org/web/2016id_/http://www.slack.net/~ant/nes-hacks/full_nes_palette.nes", "715494583c17c3884923e47032374da12f0a8aac3b5e68dc59a29fd02f005033", "tas_full_nes_palette.nes"),
    # Alter Ego (#103a): Shiru's freeware NES homebrew, downloaded from the developer's own site, and
    # the TASVideos publication 4129M (aiqiyou, 06:35.615) that plays it. The ROM's notes.txt and
    # the game page say "freeware" (rights to the concept, title and music stay with Denis Grachev and
    # Kulor), the developer links the zip for download, and RetroAchievements and REG Linux redistribute
    # it the same way. A fourth field names the member to extract from a zip; the sha256 is that of the
    # extracted file. Its PRG+CHR md5 32bff38b91f5eb2cb523d4266b74f7b2 is the movie header's romChecksum.
    ("https://shiru.untergrund.net/files/nes/alter_ego.zip", "5749ebab0287e857e5f860f6c7c8681bdc695905fd43123c5e71f720324936ce", "alter_ego.nes", "alter_ego/Alter_Ego.nes"),
    ("https://tasvideos.org/4129M?handler=Download", "14e7a58d76fa1c13fa9ec6d80f0487702bc3e2f95da95fd7009f9b99dac95441", "movies/aiqiyou-alterego.fm2", "aiqiyou-alterego.fm2"),
    ("https://raw.githubusercontent.com/100thCoin/AccuracyCoin/b4b5952f8ef57618d798c8d97cd099ab352e62e6/AccuracyCoin.nes", "86ec57789bd7421108cd76d22290d8a24e91b49f8b8b3ddcf09df7847357c6d8"),
]

# Downloads that are archives, with a file taken out of each (#103): (url, sha256 of the download,
# member inside it, file name to save as, sha256 of the saved file). The movies go to roms/movies/.
# The Banana Nana ROM is the No-Intro-named build from the Internet Archive; it is a 7z, so it needs a
# `7z`/`7za`/`7zz` on PATH (or the py7zr module). The TASVideos movie is a zip that holds the .bk2.
ARCHIVES = [
    (
        "https://archive.org/download/nes-usa-all-europe-world-japan-en-exclusives/Banana%20Nana%20%28World%29%20%28Aftermarket%29%20%28Unl%29.7z",
        "213bc3736e52da81f3f66abcae4fcb7a81e6f3c9a7c1ab0f1b03b3dd97aeefb3",
        "Banana Nana (World) (Aftermarket) (Unl).nes",
        "banana_nana.nes",
        "670adee67d4a63c2812d5c2517b6b98218e7bd67fda148eeb5386af5d4241446",
    ),
    (
        "https://tasvideos.org/5016M?handler=Download",
        "ecd4854c1ace5b34ea1f58eb32c01452218762ca56ecd3bee545db14a3edaff9",
        "sheschardcore-banananana.bk2",
        "movies/sheschardcore-banananana.bk2",
        "bfe2b0aea38283974d6c91ca6604444b6392fd2e9f36bc018ad47db3d41695b1",
    ),
]


def extract_member(data, member):
    """Return the bytes of `member` from a zip or 7z archive held in `data`, or None."""
    if data[:2] == b"PK":
        with zipfile.ZipFile(io.BytesIO(data)) as z:
            return z.read(member)
    with tempfile.TemporaryDirectory() as tmp:
        archive = os.path.join(tmp, "a.7z")
        with open(archive, "wb") as f:
            f.write(data)
        tool = next((t for t in ("7z", "7za", "7zz", "7zr") if shutil.which(t)), None)
        if tool is None:
            # The standard Windows install, named from the environment so no drive path is
            # hard-coded (the scrub test forbids tracked drive-letter paths).
            seven_zip = os.path.join(os.environ.get("ProgramFiles", ""), "7-Zip", "7z.exe")
            if os.path.exists(seven_zip):
                tool = seven_zip
        if tool is not None:
            subprocess.run([tool, "x", "-y", "-o" + tmp, archive], check=True, stdout=subprocess.DEVNULL)
        else:
            import py7zr  # noqa: PLC0415 - optional

            with py7zr.SevenZipFile(archive) as z:
                z.extractall(tmp)
        with open(os.path.join(tmp, member), "rb") as f:
            return f.read()


def fetch_archives(rom_dir):
    failures = 0
    for url, archive_sha, member, name, sha in ARCHIVES:
        dest = os.path.join(rom_dir, *name.split("/"))
        if os.path.exists(dest):
            with open(dest, "rb") as f:
                if hashlib.sha256(f.read()).hexdigest() == sha:
                    print("ok   " + name)
                    continue
        try:
            request = urllib.request.Request(url, headers={"User-Agent": "Mozilla/5.0"})
            with urllib.request.urlopen(request, timeout=60) as response:
                data = response.read()
        except Exception:
            print("FAIL " + name + ": download error")
            failures += 1
            continue
        if hashlib.sha256(data).hexdigest() != archive_sha:
            print("FAIL " + name + ": archive sha256 mismatch")
            failures += 1
            continue
        try:
            body = extract_member(data, member)
        except Exception as e:
            print("FAIL " + name + ": cannot extract " + member + " (" + type(e).__name__ + ": " + str(e) + ")")
            failures += 1
            continue
        if hashlib.sha256(body).hexdigest() != sha:
            print("FAIL " + name + ": sha256 mismatch")
            failures += 1
            continue
        os.makedirs(os.path.dirname(dest), exist_ok=True)
        with open(dest, "wb") as f:
            f.write(body)
        print("got  " + name)
    return failures


def main():
    rom_dir = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "roms")
    os.makedirs(rom_dir, exist_ok=True)
    failures = 0

    for entry in FILES:
        path, sha = entry[0], entry[1]
        basename = entry[2] if len(entry) > 2 else os.path.basename(path)
        member = entry[3] if len(entry) > 3 else None
        dest = os.path.join(rom_dir, basename)
        os.makedirs(os.path.dirname(dest), exist_ok=True)

        if os.path.exists(dest):
            with open(dest, "rb") as f:
                digest = hashlib.sha256(f.read()).hexdigest()
            if digest == sha:
                print("ok   " + basename)
                continue

        try:
            url = path if path.startswith("https://") else BASE + path
            # shiru.untergrund.net answers 403 to a request with no Accept header (urllib sends none).
            request = urllib.request.Request(url, headers={"User-Agent": "nes-rust-fetch-test-roms/1.0", "Accept": "*/*"})
            with urllib.request.urlopen(request, timeout=60) as response:
                data = response.read()
            if member:
                data = zipfile.ZipFile(io.BytesIO(data)).read(member)
        except Exception:
            print("FAIL " + basename + ": download error")
            failures += 1
            continue

        if hashlib.sha256(data).hexdigest() != sha:
            print("FAIL " + basename + ": sha256 mismatch")
            failures += 1
            continue

        with open(dest, "wb") as f:
            f.write(data)
        print("got  " + basename)

    failures += fetch_archives(rom_dir)
    sys.exit(1 if failures else 0)

if __name__ == "__main__":
    main()
