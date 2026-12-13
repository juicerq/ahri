<div align="center">

<img src="assets/icon.svg" width="112" alt="ícone do Ahri">

# Ahri

**Print e gravação de tela para KDE Plasma no Wayland.**<br>
Um daemon em Rust que abre na hora e copia direto para o clipboard.

![Rust](https://img.shields.io/badge/Rust-edition_2024-1d1f25?style=flat-square&logo=rust&logoColor=white)
![KDE Plasma 6](https://img.shields.io/badge/KDE_Plasma-6-1d1f25?style=flat-square&logo=kde&logoColor=white)
![Wayland](https://img.shields.io/badge/Wayland-only-1d1f25?style=flat-square&logo=wayland&logoColor=white)

<br>

<img src="docs/hero.png" alt="Overlay de print do Ahri com círculo, seta e barra de ferramentas">

</div>

<br>

## Destaques

- **Abre em cerca de 50 ms.** O daemon já está rodando, e a tela vem direto do KWin, sem diálogo de permissão.
- **Copia na hora.** O PNG vai para o clipboard em cerca de 30 ms. O vídeo vai como arquivo, pronto para colar.
- **Só 4 ferramentas.** Desenho livre, seta, quadrado e círculo, em 6 cores. Nada de menus.
- **Leve.** Sem Qt nem GTK: o overlay é uma janela layer-shell desenhada na CPU.

## Print

Aperte <kbd>Win</kbd> <kbd>Shift</kbd> <kbd>S</kbd>. A tela congela com o ponteiro do mouse, e <kbd>P</kbd> esconde ou mostra o ponteiro. Arraste uma área, marque o que importa e clique no botão amarelo da barra, ou aperte <kbd>Ctrl</kbd> <kbd>C</kbd>. Apertar o atalho de novo fecha o print sem copiar.

<table>
  <tr>
    <td><img src="docs/print.png" alt="Print com círculo e seta"></td>
    <td><img src="docs/cores.png" alt="Paleta de cores aberta"></td>
  </tr>
  <tr>
    <td align="center"><sub>Círculo e seta dentro da área</sub></td>
    <td align="center"><sub>Paleta com 6 cores</sub></td>
  </tr>
</table>

| Tecla | Ação |
| --- | --- |
| <kbd>1</kbd> ou <kbd>A</kbd> | Desenhar |
| <kbd>2</kbd> ou <kbd>D</kbd> | Seta |
| <kbd>3</kbd> ou <kbd>Q</kbd> | Quadrado |
| <kbd>4</kbd> ou <kbd>E</kbd> | Círculo |
| <kbd>5</kbd> | Abrir as cores, depois <kbd>1</kbd>–<kbd>6</kbd> para escolher |
| <kbd>C</kbd> | Próxima cor |
| <kbd>P</kbd> | Esconder ou mostrar o ponteiro do mouse |
| <kbd>Ctrl</kbd> <kbd>Z</kbd> | Desfazer |
| <kbd>Ctrl</kbd> <kbd>C</kbd> ou <kbd>Enter</kbd> | Copiar e fechar (sem área, copia a tela inteira) |
| <kbd>Espaço</kbd> segurado | Arrastar move a área |
| <kbd>Esc</kbd> | Fechar as cores, ou cancelar |

Arraste as bordas ou os cantos para redimensionar a área. O tamanho em pixels aparece enquanto você arrasta e é o tamanho exato do PNG copiado, já com a escala da tela, e a área gruda na borda da tela quando chega perto dela. Com quadrado ou círculo, arraste dentro da área para definir o tamanho. Segure <kbd>Shift</kbd> para manter os lados iguais, ou para travar a seta em ângulos de 45°. Cada traço guarda a própria cor, e todo print começa em vermelho.

Para mover a área, segure <kbd>Espaço</kbd> e arraste. As marcas ficam onde estão na tela. Arrastar fora da área começa um print novo, sem as marcas. Se foi sem querer, <kbd>Ctrl</kbd> <kbd>Z</kbd> traz a área anterior de volta com tudo. Um clique solto fora da área não apaga nada. Com dois monitores, o print abre na tela ativa do KWin (por padrão, a do mouse) e escurece a outra. Um clique na outra tela, antes de selecionar, abre o print nela. Se a área de transferência não responder, o print é salvo em `Ahri/` dentro da sua pasta de imagens (em geral `~/Imagens/Ahri/`).

## Gravação

Aperte <kbd>Win</kbd> <kbd>R</kbd> e arraste uma caixa. Segure <kbd>Espaço</kbd> no meio do arrasto para mover a caixa. A gravação começa quando você solta o mouse.

Aperte <kbd>Win</kbd> <kbd>R</kbd> de novo para parar. Um painel abre no meio da tela com o vídeo tocando. Nele você escolhe as faixas de áudio, a qualidade e onde o vídeo começa e termina.

O áudio do sistema e o do microfone são gravados em faixas separadas. Cada faixa mostra a própria onda, então dá para ver se o microfone pegou algo antes de ligar. As duas começam desligadas, e o microfone passa por uma redução de ruído que tira chiado e zumbido de fundo.

O vídeo final é preparado em segundo plano enquanto você assiste. Aperte <kbd>Ctrl</kbd> <kbd>C</kbd>: ele vai para `Ahri/` dentro da sua pasta de vídeos (em geral `~/Vídeos/Ahri/`), e o arquivo já fica no clipboard para colar no Discord, no navegador ou no gerenciador de arquivos.

| Tecla | Ação |
| --- | --- |
| <kbd>Espaço</kbd> | Tocar ou pausar |
| <kbd>1</kbd> e <kbd>2</kbd> | Ligar ou desligar o áudio do sistema e o microfone |
| <kbd>↑</kbd> e <kbd>↓</kbd> | Trocar a qualidade |
| <kbd>F</kbd> | Trocar o fps entre 30, 60 e 120 |
| <kbd>←</kbd> e <kbd>→</kbd> | Voltar ou avançar 1 segundo (segure para continuar) |
| <kbd>Shift</kbd> <kbd>←</kbd> e <kbd>Shift</kbd> <kbd>→</kbd> | Voltar ou avançar 0,1 segundo, para cortes precisos |
| <kbd>I</kbd> e <kbd>O</kbd> | Cortar o início ou o fim no ponto atual |
| <kbd>Ctrl</kbd> <kbd>C</kbd> ou <kbd>Enter</kbd> | Salvar e copiar |
| <kbd>Esc</kbd> | Descartar a gravação |

Neste painel, os números do teclado numérico precisam do NumLock ligado. Com ele desligado, as setas do teclado numérico funcionam como as setas normais. No print, o teclado numérico funciona com ou sem NumLock.

Arraste as alças amarelas da barra para cortar com o mouse, ou clique na barra para pular para um ponto. A gravação descartada vai para a lixeira, então dá para recuperar um <kbd>Esc</kbd> sem querer. Salvar e descartar mostram uma notificação curta dizendo onde o vídeo ficou.

A qualidade começa em Original, a não ser que o vídeo passe de 15 MB. O tamanho com `~` é uma estimativa. Ele vira o tamanho exato quando o vídeo daquela opção fica pronto. A gravação é feita em até 120 fps, e o vídeo final sai a 30 fps; com <kbd>F</kbd> você escolhe 60 ou 120, e no Original, no fps da gravação e sem corte, o vídeo sai sem recodificar.

<p align="center"><img src="docs/gravando.png" width="600" alt="Área sendo gravada, com a moldura vermelha por fora"></p>

A moldura fica fora da área gravada e não bloqueia cliques. Ela fica cinza enquanto a gravação termina de ser salva.

Se o Ahri ou o computador cair no meio de uma gravação, o vídeo é recuperado na próxima vez que o Ahri abrir e aparece em `Ahri/` com um aviso. Um vídeo que não dá para abrir fica com `-incompleto` no nome.

## Instalação

Precisa de KDE Plasma 6 no Wayland, Rust, [gpu-screen-recorder](https://git.dec05eba.com/gpu-screen-recorder/about/) e FFmpeg. A prévia com som usa o PipeWire (ou o PulseAudio), e o descarte usa o `gio` do glib2 para mandar o vídeo para a lixeira; os dois já vêm com o Plasma.

```sh
sudo pacman -S gpu-screen-recorder ffmpeg
git clone https://github.com/juicerq/ahri
cd ahri
./install.sh
```

O script instala o binário em `~/.local/bin`, registra o Ahri no KWin e liga um serviço systemd de usuário. <kbd>Win</kbd> <kbd>Shift</kbd> <kbd>S</kbd> e <kbd>Win</kbd> <kbd>R</kbd> passam do Spectacle para o Ahri. O Spectacle continua no <kbd>Print</kbd> e no <kbd>Win</kbd> <kbd>Shift</kbd> <kbd>R</kbd>.

Para trocar as teclas, use Configurações do Sistema → Atalhos → Ahri. A troca vale também depois de reiniciar.

### NVENC em drivers NVIDIA antigos

Se o FFmpeg do sistema exigir uma versão do NVENC mais nova que a do driver, use `./install.sh --nvenc` em Linux x86_64. O instalador baixa com `curl` o [AppImage do GPU Screen Recorder 6.1.7](https://github.com/pkgforge-dev/gpu-screen-recorder-AppImage/releases/tag/6.1.7%402026-11-17_1794934265), confere o SHA-256 e instala só o executável de captura em `~/.local/lib/ahri/`. Ele traz um FFmpeg que negocia a versão do NVENC com o driver. Mantenha o pacote do sistema instalado para o `gsr-kms-server` e o FFmpeg para a revisão.

O Ahri ainda usa a CPU se a GPU estiver indisponível. Durante uma gravação, `nvidia-smi encodersessions` mostra as sessões de codificação na GPU. Encerre a consulta com Ctrl+C. Rodar `./install.sh` preserva a escolha. Para atualizar a cópia privada, repita `./install.sh --nvenc` após atualizar o repositório. Para voltar ao gravador do sistema, rode `./install.sh --system-recorder`.

<details>
<summary>Remover</summary>

```sh
systemctl --user disable --now ahri
rm -f ~/.local/lib/ahri/gpu-screen-recorder
qdbus6 org.kde.kglobalaccel /component/ahri org.kde.kglobalaccel.Component.cleanUp
rm ~/.local/bin/ahri ~/.local/share/applications/ahri.desktop \
   ~/.local/share/icons/hicolor/scalable/apps/ahri.svg ~/.config/systemd/user/ahri.service
systemctl --user daemon-reload
```

O `qdbus6` vem do pacote `qt6-tools`. Depois, devolva <kbd>Win</kbd> <kbd>Shift</kbd> <kbd>S</kbd> e <kbd>Win</kbd> <kbd>R</kbd> ao Spectacle em Configurações do Sistema → Atalhos → Spectacle.

</details>

## Por baixo

| Parte | Como |
| --- | --- |
| Captura | `org.kde.KWin.ScreenShot2`, liberado pelo `.desktop` |
| Overlay | layer-shell com [smithay-client-toolkit](https://github.com/Smithay/client-toolkit) e [tiny-skia](https://github.com/linebender/tiny-skia) |
| Atalhos | kglobalaccel por D-Bus |
| Clipboard | `ext-data-control`, servido pelo próprio daemon |
| Gravação | `gpu-screen-recorder` em H.264, na GPU quando dá e na CPU quando não dá |
| Revisão | FFmpeg toca a prévia, desenha a onda e prepara o vídeo final |

<br>

<div align="center">
<sub>O nome é uma homenagem à Ahri, minha gatinha.</sub>
</div>
